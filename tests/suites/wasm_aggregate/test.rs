//! Storage invariants for Wasm aggregates and raw bytes.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_wasm_host::{Local, run, wat};
use willclimb::module::{HeapType, Immediate, Instruction, MemArg, Packed, ValType, opcode as op};
use willclimb::{Error, Limits, Policy, Reference, Store, Trap, Value, parse};
use willclimb_aggregate::{Context, Heap};
use willclimb_memory::{Modified, access, unpack, width};
use willclimb_stack::Stack;
use willclimb_task::{List, Task};

/// Array creation and in-place initialization from data preserve signaling
/// NaN payloads without converting the bytes through host floats.
#[test]
fn data_bits() {
    let source = wat(include_str!("cases/data_bits.wat"));
    let host = Local::default();
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let read = store.export(instance, "read").unwrap();
    assert_eq!(
        run(store.invoke(read, &[])).unwrap(),
        [Value::F32(0x7f80_0001), Value::F64(0xfff0_0000_0000_00fe)]
    );
}

/// Invalid memory operands cannot turn a guest reference into raw bytes,
/// even if the invocation bypasses the validator.
#[test]
fn reference_storage() {
    let packed = Packed::Value(ValType::reference(true, HeapType::Any));
    assert_eq!(width(packed), Err(Trap::InvalidState));
    assert_eq!(unpack(&[0; 16], packed), Err(Trap::InvalidState));
    let mem = MemArg {
        memory: 0,
        align: 0,
        offset: 0,
        lane: 0,
    };
    let mut bytes = [1; 16];
    let mut modified = Modified::default();
    let mut values = [Value::Ref(Reference::I31(0)), Value::I32(0)].into_iter();
    assert_eq!(
        access(&mut bytes, &mut modified, op::I32_STORE, mem, || {
            Ok(values.next().unwrap())
        }),
        Err(Trap::InvalidState)
    );
    assert_eq!(
        access(&mut bytes, &mut modified, op::NOP, mem, || {
            Ok(Value::I32(0))
        }),
        Err(Trap::InvalidState)
    );
    assert_eq!(bytes, [1; 16]);
    assert!(modified.range().is_empty());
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
    let mut stack = List::new(&host);
    let mut heap = Heap::new(&host);
    run(stack.push(&mut task, Value::Ref(Reference::Struct(0)))).unwrap();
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
            view: module.view(),
            data: &[],
            elem: &[],
        };
        assert_eq!(
            run(heap.execute(&mut task, &mut stack, ins, context)),
            Err(Error::InvalidState)
        );
    }
    assert_eq!(heap.objects.count(), 0);
    assert_eq!(heap.cells.count(), 0);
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
    run(stack.values.push(&mut task, Value::I32(5))).unwrap();
    for (base, arity) in [(1, 1), (0, 2)] {
        assert_eq!(
            run(stack.keep(&mut task, base, arity)),
            Err(Error::InvalidState)
        );
        assert_eq!(stack.values.read(), &[Value::I32(5)]);
    }
    let ins = Instruction {
        op: op::BLOCK,
        arg: Immediate::None,
        next: 0,
    };
    assert_eq!(
        run(stack.block(&mut task, module.view(), 0, ins)),
        Err(Error::InvalidState)
    );
    assert!(stack.labels.read().is_empty());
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
    let read = store.export(instance, "read").unwrap();
    assert_eq!(
        run(store.invoke(read, &[])).unwrap(),
        [-1, i32::from(u16::MAX), -128, 128].map(Value::I32)
    );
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
    let compare = store.export(instance, "compare").unwrap();
    let memory = store.export(instance, "memory").unwrap();
    let id = willclimb::MirrorId::new(0, 0).unwrap();
    let len = store.memory(memory).unwrap().len();
    let refresh = willclimb::SyncDirection::Refresh;
    store
        .sync_memory(memory, id, len, refresh, |_, _| Ok(()))
        .unwrap();
    for (expected, replacement) in [(0, 0), (1, 7)] {
        let args = [Value::I64(expected), Value::I64(replacement)];
        assert_eq!(run(store.invoke(compare, &args)).unwrap(), [Value::I64(0)]);
        store
            .sync_memory(memory, id, len, refresh, |_, transfer| {
                let willclimb::MirrorTransfer::Refresh { source, modified } = transfer else {
                    panic!("expected a refresh");
                };
                assert_eq!(source[8], 0);
                assert_eq!(modified, 8..9);
                Ok(())
            })
            .unwrap();
    }
}
