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
    let source = wat(r#"
      (module
        (type $a (array f32))
        (type $b (array (mut f64)))
        (data $bytes "\01\00\80\7f\fe\00\00\00\00\00\f0\ff")
        (func (export "read") (result f32 f64)
          (local $dest (ref null $b))
          (array.get $a (array.new_data $a $bytes (i32.const 0) (i32.const 1)) (i32.const 0))
          (local.set $dest (array.new_default $b (i32.const 1)))
          (array.init_data $b $bytes (local.get $dest) (i32.const 0) (i32.const 4) (i32.const 1))
          (array.get $b (local.get $dest) (i32.const 0))))
    "#);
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
        &wat("(module (type (func)) (type (struct)) (type (array i32)))"),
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
    let module = parse(&host, &wat("(module (func block end))"), Limits::default()).unwrap();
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
    let source = wat(r#"
      (module
        (type $s (struct (field i8)))
        (type $a (array i16))
        (memory 1)
        (data (i32.const 0) "\80")
        (func (export "read") (result i32 i32 i32 i32)
          (struct.get_s $s 0 (struct.new $s (i32.const 255)))
          (array.get_u $a (array.new $a (i32.const -1) (i32.const 1)) (i32.const 0))
          (i16x8.extract_lane_s 0 (v128.load8x8_s (i32.const 0)))
          (i16x8.extract_lane_u 0 (v128.load8x8_u (i32.const 0)))))
    "#);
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
    let source = wat(r#"
        (module
          (memory (export "memory") 1 1 shared)
          (func (export "compare") (param i64 i64) (result i64)
            i32.const 8 local.get 0 local.get 1 i64.atomic.rmw8.cmpxchg_u))
    "#);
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
