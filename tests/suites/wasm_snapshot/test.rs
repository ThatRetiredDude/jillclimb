//! Example in-memory snapshot codec. A real host must bind the checkpoint,
//! module identities and stream together, authenticate them before restore,
//! bound codec work and storage, and authorize external identities anew.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::Ordering::SeqCst;

use jillclimb_wasm_host::{Bounded, Local, Reader, Saved, Stream, run, wat};
use willclimb::{
    Checkpoint, Error, Extern, HostError, Instance, Limit, Limits, Policy, Record, Reference,
    Resource, SnapshotError, SnapshotWriter, Store, Trap, Value, parse,
};

const SOURCE: &str = r#"(module
  (import "app" "effect" (func $effect (param i32) (result i32)))
  (export "effect" (func $effect))
  (tag (export "tag") (param i32))
  (memory (export "mem") 1 2)
  (table (export "tab") 1 2 funcref)
  (global $g (export "g") (mut i32) (i32.const 0))
  (data (i32.const 0) "A")
  (data $pass "B")
  (elem $elems func $f)
  (func $f (result i32) (global.get $g))
  (func $init (global.set $g (call $effect (i32.const 2))))
  (start $init)
  (func (export "seed")
    (drop (memory.grow (i32.const 1)))
    (drop (table.grow (ref.null func) (i32.const 1)))
    (memory.init $pass (i32.const 65536) (i32.const 0) (i32.const 1))
    (data.drop $pass)
    (table.init $elems (i32.const 1) (i32.const 0) (i32.const 1))
    (elem.drop $elems))
  (func (export "data") (memory.init $pass (i32.const 0) (i32.const 0) (i32.const 1)))
  (func (export "elem") (table.init $elems (i32.const 0) (i32.const 0) (i32.const 1))))"#;

const ALIAS: &str = r#"(module
  (import "a" "effect" (func $effect (param i32) (result i32)))
  (import "a" "tag" (tag $err (param i32)))
  (import "a" "mem" (memory 2 2))
  (import "a" "tab" (table 2 2 funcref))
  (import "a" "g" (global $g (mut i32)))
  (export "effect" (func $effect))
  (export "tag" (tag $err))
  (func (export "read") (result i32 i32 i32 i32 i32)
    memory.size table.size
    (i32.load8_u (i32.const 0))
    (i32.load8_u (i32.const 65536))
    (call_indirect (result i32) (i32.const 1)))
  (func (export "write") (param i32)
    (i32.store8 (i32.const 0) (local.get 0))
    (global.set $g (local.get 0))))"#;

const HEAP: &str = r#"(module
  (type $node (struct (field (mut (ref null $node))) (field (mut i32))))
  (type $array (array (mut (ref null $node))))
  (tag $error (param (ref $node)))
  (global $nodes (mut (ref null $array)) (ref.null $array))
  (global $ext (mut externref) (ref.null extern))
  (global $err (mut exnref) (ref.null exn))
  (func (export "seed") (local $n (ref null $node))
    (local.set $n (struct.new $node (ref.null $node) (i32.const 7)))
    (struct.set $node 0 (local.get $n) (local.get $n))
    (global.set $nodes (array.new $array (local.get $n) (i32.const 2)))
    (global.set $ext (extern.convert_any (local.get $n)))
    (global.set $err (block $h (result exnref)
      (try_table (catch_all_ref $h)
        (throw $error (ref.as_non_null (local.get $n))))
      unreachable)))
  (func (export "read") (result i32 i32 i32 i32)
    (local $n (ref null $node))
    (local.set $n (block $h (result (ref $node))
      (try_table (catch $error $h) (throw_ref (global.get $err)))
      unreachable))
    (ref.eq (local.get $n) (struct.get $node 0 (local.get $n)))
    (ref.eq (local.get $n) (array.get $array (global.get $nodes) (i32.const 1)))
    (ref.eq (local.get $n) (ref.cast (ref $node) (any.convert_extern (global.get $ext))))
    (struct.get $node 1 (local.get $n)))
  (func (export "write") (param i32)
    (struct.set $node 1 (array.get $array (global.get $nodes) (i32.const 0)) (local.get 0))))"#;

fn snapshot(store: &Store<'_, Local>) -> (Checkpoint, Stream) {
    let mut stream = Stream::default();
    let spent = store.spent();
    let checkpoint = store.snapshot(&mut stream).unwrap();
    assert_eq!(store.spent(), spent);
    assert_eq!(checkpoint.fuel, spent);
    (checkpoint, stream)
}

fn call(
    store: &mut Store<'_, Local>,
    instance: Instance,
    name: &str,
    args: &[Value],
) -> Result<Vec<Value>, Error> {
    let export = store.export(instance, name).unwrap();
    run(store.invoke(export, args)).map(<[Value]>::to_vec)
}

/// Rejecting an instance before registration preserves callable exports
/// and leaves the same snapshot available to the host.
#[test]
fn instance_quota_admission() {
    let host = Local::default();
    let bytes = wat(r#"(module (func (export "read") (result i32) i32.const 42))"#);
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut policy = Policy::default();
    policy.set(Resource::Modules, Limit::Finite(1));
    let mut store = Store::new(&host, policy);
    let first = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let f = store.export(first, "read").unwrap();
    let (before, stream) = snapshot(&store);
    assert_eq!(
        run(store.instantiate(&module, |_, _, _| None)),
        Err(Error::Limit(Resource::Modules))
    );
    assert_eq!(store.snapshot(&mut Reader(&stream.0)).unwrap(), before);
    assert_eq!(run(store.invoke(f, &[])).unwrap(), [Value::I32(42)]);
}

/// A valid memory64 minimum can exceed the host byte address space.
/// Reject it without registering a partial instance or retiring the store.
#[test]
fn storage_extent_admission() {
    let host = Local::default();
    let first = parse(&host, &wat("(module)"), Limits::default()).unwrap();
    let bytes = wat("(module (memory i64 281474976710656))");
    let huge = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&first, |_, _, _| None)).unwrap();
    let (before, stream) = snapshot(&store);
    assert_eq!(
        run(store.instantiate(&huge, |_, _, _| None)),
        Err(Error::Overflow)
    );
    assert_eq!(store.snapshot(&mut Reader(&stream.0)).unwrap(), before);
    run(store.instantiate(&first, |_, _, _| None)).unwrap();
}

/// Each minimum fits separately on a 64-bit host. Their sum does not.
/// Large declared maxima alone must not consume initial storage.
#[test]
fn combined_extent_admission() {
    let host = Local::default();
    let small = wat("(module (memory i64 0 281474976710656))");
    let first = parse(&host, &small, Limits::default()).unwrap();
    let bytes = wat("(module (memory i64 140737488355328) (memory i64 140737488355328))");
    let huge = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&first, |_, _, _| None)).unwrap();
    let (before, stream) = snapshot(&store);
    assert_eq!(
        run(store.instantiate(&huge, |_, _, _| None)),
        Err(Error::Overflow)
    );
    assert_eq!(store.snapshot(&mut Reader(&stream.0)).unwrap(), before);
}

/// Restore grown memory, table aliases, global identity and dropped segments.
/// An imported host service stays unbound unless explicitly authorized. Start
/// and active segment writes must never be replayed during restore.
#[test]
fn restore_imports() {
    let host = Local::default();
    let source = parse(&host, &wat(SOURCE), Limits::default()).unwrap();
    let alias = parse(&host, &wat(ALIAS), Limits::default()).unwrap();
    let modules = [&source, &alias];
    let mut store = Store::new(&host, Policy::default());
    let a = run(store.instantiate(&source, |_, ns, name| {
        (ns == "app" && name == "effect").then_some(Extern::Host(1))
    }))
    .unwrap();
    call(&mut store, a, "seed", &[]).unwrap();
    let b = run(store.instantiate(&alias, |s, ns, name| {
        assert_eq!(ns, "a");
        s.export(a, name)
    }))
    .unwrap();
    call(&mut store, b, "write", &[Value::I32(9)]).unwrap();
    assert_eq!(host.calls.load(SeqCst), 1);
    let (checkpoint, stream) = snapshot(&store);
    let mut reader = Reader(&stream.0);
    let denied = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &modules,
        &mut reader,
        |_, _, _, _| None,
    ));
    assert_eq!(
        denied.err(),
        Some(SnapshotError::Runtime(Error::Unlinkable))
    );
    let mut authorized = 0;
    let mut clone = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &modules,
        &mut Reader(&stream.0),
        |owner, ns, name, key| {
            assert_eq!((owner, ns, name, key), (a, "app", "effect", 1));
            authorized += 1;
            Some(0)
        },
    ))
    .unwrap();
    assert_eq!(authorized, 1);
    assert_eq!(
        clone.export(b, "tag"),
        Some(clone.export(a, "tag").unwrap())
    );
    assert_eq!(clone.spent(), store.spent());
    assert_eq!(clone.live(), store.live());
    assert_eq!(host.calls.load(SeqCst), 1);
    let expected = [2, 2, 9, 66, 9].map(Value::I32);
    assert_eq!(call(&mut clone, b, "read", &[]).unwrap(), expected);
    assert_eq!(
        call(&mut clone, a, "data", &[]),
        Err(Error::Trap(Trap::MemoryBounds))
    );
    assert_eq!(
        call(&mut clone, a, "elem", &[]),
        Err(Error::Trap(Trap::TableBounds))
    );
    call(&mut clone, b, "write", &[Value::I32(3)]).unwrap();
    assert_eq!(
        clone.global(clone.export(a, "g").unwrap()),
        Ok(Value::I32(3))
    );
    assert_eq!(clone.memory(clone.export(a, "mem").unwrap()).unwrap()[0], 3);
    assert_eq!(call(&mut store, b, "read", &[]).unwrap(), expected);
    // Rebinding the provider also changes the consumer's alias.
    assert_eq!(
        call(&mut clone, b, "effect", &[Value::I32(8)]),
        Err(Error::Host(HostError::Denied))
    );
    assert_eq!(host.calls.load(SeqCst), 1);
}

/// Cycles, shared array cells, internal externrefs, and exception payloads
/// must still point to the same object. A fresh restore never aliases its source.
#[test]
fn restore_heap() {
    let host = Local::default();
    let module = parse(&host, &wat(HEAP), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    call(&mut store, instance, "seed", &[]).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let mut clone = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(clone.spent(), store.spent());
    assert_eq!(
        call(&mut clone, instance, "read", &[]).unwrap(),
        [1, 1, 1, 7].map(Value::I32)
    );
    call(&mut clone, instance, "write", &[Value::I32(3)]).unwrap();
    assert_eq!(
        call(&mut clone, instance, "read", &[]).unwrap(),
        [1, 1, 1, 3].map(Value::I32)
    );
    assert_eq!(
        call(&mut store, instance, "read", &[]).unwrap(),
        [1, 1, 1, 7].map(Value::I32)
    );
}

/// Import checks share provisional types. After an abandoned collection,
/// another instance and its snapshot use only committed identities.
#[test]
fn concrete_import_collection() {
    let host = Local::default();
    let source = parse(
        &host,
        &wat(r#"(module (func (export "f")))"#),
        Limits::default(),
    )
    .unwrap();
    let target = parse(
        &host,
        &wat(r#"(module
        (type $unit (func))
        (import "" "a" (global (ref $unit)))
        (import "" "b" (global (ref $unit)))
        (export "g" (global 1)))"#),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&source, |_, _, _| None)).unwrap();
    let Extern::Func(f) = store.export(i, "f").unwrap() else {
        panic!("function")
    };
    let value = Value::Ref(Reference::Func(f));
    assert_eq!(store.begin_import_checks(&target), 2);
    let start = store.spent();
    run(store.check_import_global(&target, 0, value)).unwrap();
    let mid = store.spent();
    run(store.check_import_global(&target, 1, value)).unwrap();
    assert!(store.spent() - mid < mid - start);
    assert_eq!(store.sources().len(), 1);

    let (checkpoint, stream) = snapshot(&store);
    let mut cloned = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &[&source],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    for s in [&mut store, &mut cloned] {
        assert_eq!(s.begin_import_checks(&target), 2);
        run(s.check_import_global(&target, 0, value)).unwrap();
        // Reentry can register types between consecutive import getters.
        run(s.instantiate(&source, |_, _, _| None)).unwrap();
        run(s.check_import_global(&target, 1, value)).unwrap();
        let mut partial = run(s.imports(&target)).unwrap();
        partial.immutable(value).unwrap();
        assert_eq!(partial.finish().err(), Some(Error::Unlinkable));

        let mut imports = run(s.imports(&target)).unwrap();
        imports.immutable(value).unwrap();
        imports.immutable(value).unwrap();
        assert_eq!(imports.immutable(value), Err(Error::Unlinkable));
        let willclimb::Step::Instance(i) = run(imports.finish().unwrap().link()).unwrap() else {
            panic!("instance")
        };
        let g = s.export(i, "g").unwrap();
        assert_eq!(s.global(g).unwrap(), value);
        let (checkpoint, stream) = snapshot(s);
        let restored = run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&source, &source, &target],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
        .unwrap();
        assert_eq!(restored.global(g).unwrap(), value);
    }
    assert_eq!(store.spent(), cloned.spent());
    assert_eq!(store.live(), cloned.live());
}

/// Unknown versions, mismatched binaries, every truncation, wrong record
/// types, invalid handles and trailing records fail before publication.
#[test]
fn reject_corruption() {
    let host = Local::default();
    let module = parse(&host, &wat(HEAP), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    call(&mut store, instance, "seed", &[]).unwrap();
    let (mut checkpoint, stream) = snapshot(&store);
    let restore = |checkpoint: &Checkpoint, items: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            checkpoint,
            &[&module],
            &mut Reader(items),
            |_, _, _, _| None,
        ))
        .err()
    };
    let old = checkpoint.version;
    checkpoint.version += 1;
    assert_eq!(
        restore(&checkpoint, &stream.0),
        Some(SnapshotError::Version)
    );
    checkpoint.version = old;
    let mut header = stream.0.clone();
    header[0] = Saved::Count(usize::MAX);
    assert_eq!(restore(&checkpoint, &header), Some(SnapshotError::Version));
    header[0] = stream.0[0].clone();
    header[1] = Saved::Count(0);
    assert_eq!(restore(&checkpoint, &header), Some(SnapshotError::Identity));
    header[1] = stream.0[1].clone();
    // The fourth capacity record reserves storage for the defined globals.
    header[5] = Saved::Count(0);
    assert!(restore(&checkpoint, &header).is_some());
    let changed = parse(
        &host,
        &wat(&HEAP.replace("const 7", "const 6")),
        Limits::default(),
    )
    .unwrap();
    let wrong = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &[&changed],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ));
    assert_eq!(wrong.err(), Some(SnapshotError::Identity));
    for n in 0..stream.0.len() {
        assert!(
            restore(&checkpoint, &stream.0[..n]).is_some(),
            "truncated at {n}"
        );
        let mut copy = stream.0.clone();
        copy[n] = match copy[n] {
            Saved::Count(_) => Saved::Value(Value::I32(0)),
            _ => Saved::Count(0),
        };
        assert!(
            restore(&checkpoint, &copy).is_some(),
            "wrong record type at {n}"
        );
        if matches!(stream.0[n], Saved::Value(Value::Ref(_))) {
            copy[n] = Saved::Value(Value::I32(42));
            assert_eq!(restore(&checkpoint, &copy), Some(SnapshotError::Identity));
            copy[n] = Saved::Value(Value::Ref(Reference::Struct(usize::MAX)));
            assert!(
                restore(&checkpoint, &copy).is_some(),
                "invalid reference at {n}"
            );
        }
    }
    let mut tail = stream.0.clone();
    tail.push(Saved::Count(0));
    assert!(restore(&checkpoint, &tail).is_some());
}

/// Snapshot I/O has separate limits and cannot replenish spent guest fuel.
#[test]
fn snapshot_limits() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat("(module (func (export \"f\")))"),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    call(&mut store, i, "f", &[]).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    for remaining in [0, checkpoint.bytes - 1, checkpoint.bytes] {
        let expected = (remaining < checkpoint.bytes)
            .then_some(SnapshotError::Runtime(Error::Host(HostError::Denied)));
        let mut writer = Bounded {
            codec: Stream::default(),
            remaining,
        };
        assert_eq!(store.snapshot(&mut writer).err(), expected);
        let mut reader = Bounded {
            codec: Reader(&stream.0),
            remaining,
        };
        let input = run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut reader,
            |_, _, _, _| None,
        ));
        assert_eq!(input.err(), expected);
    }
    let mut restricted = Policy::permissive();
    restricted.set(Resource::Fuel, Limit::Finite(store.spent()));
    let restored = run(Store::restore(
        &host,
        restricted,
        &checkpoint,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(restored.spent(), store.spent());
    assert_eq!(
        restored.policy().limit(Resource::Fuel),
        Limit::Finite(store.spent())
    );
    assert_eq!(
        restored.policy().limit(Resource::Frames),
        store.policy().limit(Resource::Frames)
    );
}

/// Two imports of one host function in the same instance yield one
/// authorization and keep one function identity after rebinding.
#[test]
fn alias_in_first_instance() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(r#"(module
        (import "app" "one" (func $one (param i32) (result i32)))
        (import "app" "two" (func $two (param i32) (result i32)))
        (export "one" (func $one))
        (export "two" (func $two)))"#),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let id = run(store.instantiate(&module, |_, _, name| match name {
        "one" => Some(Extern::Host(1)),
        "two" => Some(Extern::Func(0)),
        _ => None,
    }))
    .unwrap();
    let (checkpoint, mut stream) = snapshot(&store);
    let mut calls = 0;
    let mut restored = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, name, key| {
            calls += 1;
            assert_eq!(name, "one");
            Some(key)
        },
    ))
    .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(restored.export(id, "one"), restored.export(id, "two"));
    assert_eq!(
        call(&mut restored, id, "two", &[Value::I32(9)]).unwrap(),
        [Value::I32(9)]
    );
    let binding = stream
        .0
        .iter_mut()
        .find(|r| matches!(r, Saved::Binding(_)))
        .unwrap();
    *binding = Saved::Count(0);
    let wrong = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ));
    assert_eq!(wrong.err(), Some(SnapshotError::Identity));
}

/// Codec interruption leaves no usable partial snapshot. A later operation
/// can write a complete stream without guest work or state changes.
#[test]
fn cancellation_and_checkpoint_bounds() {
    struct Cancel<'a>(&'a Local);
    impl SnapshotWriter for Cancel<'_> {
        fn write(&mut self, _: Record<'_>) -> Result<(), SnapshotError> {
            self.0.cancelled.store(true, SeqCst);
            Ok(())
        }
    }
    let host = Local::default();
    let module = parse(&host, &wat("(module (func))"), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    assert_eq!(
        store.snapshot(&mut Cancel(&host)),
        Err(SnapshotError::Runtime(Error::Cancelled))
    );
    host.cancelled.store(false, SeqCst);
    let (checkpoint, stream) = snapshot(&store);
    let restore = |policy, checkpoint: &Checkpoint| {
        run(Store::restore(
            &host,
            policy,
            checkpoint,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
        .err()
    };
    host.cancelled.store(true, SeqCst);
    assert_eq!(
        restore(Policy::default(), &checkpoint),
        Some(SnapshotError::Runtime(Error::Cancelled))
    );
    host.cancelled.store(false, SeqCst);
    for resource in [
        Resource::Modules,
        Resource::Fuel,
        Resource::MemoryBytes,
        Resource::VerifyWork,
    ] {
        let mut policy = Policy::default();
        policy.set(resource, Limit::Finite(0));
        assert_eq!(
            restore(policy, &checkpoint),
            Some(SnapshotError::Runtime(Error::Limit(resource)))
        );
    }
    // A false saved extent is not a request for more credit. Reject the
    // first capacity before allocating, even under a permissive host policy.
    let mut empty = checkpoint.clone();
    empty.memory = 0;
    let before = host.reservations.load(SeqCst);
    assert_eq!(
        restore(Policy::permissive(), &empty),
        Some(SnapshotError::Identity)
    );
    assert_eq!(host.reservations.load(SeqCst), before);
    for delta in [-1, 1] {
        let mut bad = checkpoint.clone();
        bad.bytes = checkpoint.bytes.checked_add_signed(delta).unwrap();
        assert_eq!(
            restore(Policy::default(), &bad),
            Some(SnapshotError::Identity)
        );
        let mut bad = checkpoint.clone();
        bad.memory = checkpoint.memory.checked_add_signed(delta).unwrap();
        assert_eq!(
            restore(Policy::default(), &bad),
            Some(SnapshotError::Identity)
        );
    }
}

/// Restored GC cells must fit both the struct shape and the declared packed widths.
#[test]
fn packed_fields() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(r#"(module
      (type $s (struct (field i8) (field i16)))
      (type $short (struct (field i8)))
      (func (export "seed") (drop (struct.new $s (i32.const 200) (i32.const 50000)))))"#),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    call(&mut store, instance, "seed", &[]).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let restore = |items: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(items),
            |_, _, _, _| None,
        ))
        .err()
    };
    assert_eq!(restore(&stream.0), None);
    let cell = stream
        .0
        .iter()
        .position(|r| matches!(r, Saved::Value(Value::I32(200))))
        .unwrap();
    for (pos, replacement) in [
        (cell - 2, Saved::Count(1)),
        (cell - 1, Saved::Count(usize::MAX)),
        (cell, Saved::Value(Value::I32(256))),
        (cell + 1, Saved::Value(Value::I32(65536))),
    ] {
        let mut changed = stream.0.clone();
        changed[pos] = replacement;
        assert_eq!(restore(&changed), Some(SnapshotError::Identity));
    }
}

/// Restored memories contain whole pages within declared limits. A passive
/// segment must be intact or dropped even when the memory uses i64 addresses.
#[test]
fn memory_and_segment_lengths() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(r#"(module (memory i64 1 2) (data "xyz"))"#),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (checkpoint, mut stream) = snapshot(&store);
    let restore = |checkpoint: &Checkpoint, items: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            checkpoint,
            &[&module],
            &mut Reader(items),
            |_, _, _, _| None,
        ))
        .err()
    };
    assert_eq!(restore(&checkpoint, &stream.0), None);
    let page = 65_536;
    let mem = stream
        .0
        .iter()
        .position(|r| matches!(r, Saved::Bytes(bytes) if bytes.len()==page))
        .unwrap();
    for len in [0, page - 1, page * 3] {
        let mut changed = stream.0.clone();
        changed[mem] = Saved::Bytes(vec![0; len]);
        let mut bad = checkpoint.clone();
        bad.bytes = bad.bytes - page + len;
        assert_eq!(restore(&bad, &changed), Some(SnapshotError::Identity));
    }
    stream.0[mem + 1] = Saved::Count(2);
    assert_eq!(
        restore(&checkpoint, &stream.0),
        Some(SnapshotError::Identity)
    );
}

/// The checkpoint pays for a shared binary once, not once per instance.
/// A reference to that image must not authorize a different binary.
#[test]
fn shared_module_payload() {
    let host = Local::default();
    let mut bytes = wat("(module)");
    // An inert custom section with an empty name and 4095 bytes of data.
    bytes.extend([0, 0x80, 0x20]);
    bytes.extend([0; 4096]);
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let other = parse(&host, &wat("(module)"), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::permissive());
    let mut modules = vec![&module; 64];
    modules[1] = &other;
    for m in &modules {
        run(store.instantiate(m, |_, _, _| None)).unwrap();
    }
    let (saved, stream) = snapshot(&store);
    let copies = stream
        .0
        .iter()
        .filter(|r| matches!(r, Saved::Bytes(b) if *b == bytes))
        .count();
    assert_eq!(copies, 1);
    assert!(saved.bytes < bytes.len() + 64 * modules.len());
    let restore = |modules: &[&willclimb::Module<Local>], records: &[Saved]| {
        let mut policy = Policy::permissive();
        policy.set(
            Resource::VerifyWork,
            Limit::Finite(bytes.len() + 32 * modules.len()),
        );
        run(Store::restore(
            &host,
            policy,
            &saved,
            modules,
            &mut Reader(records),
            |_, _, _, _| None,
        ))
        .map(|copy| {
            assert_eq!(copy.spent(), store.spent());
            assert_eq!(
                copy.snapshot(&mut Reader(&stream.0)).unwrap().bytes,
                saved.bytes
            );
        })
    };
    restore(&modules, &stream.0).unwrap();
    let mut corrupted = stream.0.clone();
    let first = corrupted
        .iter()
        .position(|r| matches!(r, Saved::Bytes(_)))
        .unwrap();
    // Neither a forward reference, a different image, nor a chain of
    // references is a direct reference to the first matching instance.
    for id in [63, 1, 2, usize::MAX] {
        corrupted[first + 3] = Saved::Count(id);
        assert_eq!(restore(&modules, &corrupted), Err(SnapshotError::Identity));
    }
    modules[63] = &other;
    assert_eq!(restore(&modules, &stream.0), Err(SnapshotError::Identity));
}

/// Unrelated earlier instances must not be searched for each incoming
/// type. Equal signatures in distinct images still link after restore.
#[test]
fn indexed_type_restore() {
    const N: usize = 128;
    let host = Local::default();
    let empty = parse(&host, &wat("(module)"), Limits::default()).unwrap();
    let source = wat(r#"(module (func (export "f") (result i32) i32.const 42))"#);
    let typed: Vec<_> = (0..N)
        .map(|_| parse(&host, &source, Limits::default()).unwrap())
        .collect();
    let modules: Vec<_> = std::iter::repeat_n(&empty, N).chain(&typed).collect();
    let import = wat(r#"(module (import "" "f" (func (result i32))) (export "read" (func 0)))"#);
    let consumer = parse(&host, &import, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::permissive());
    let mut last = None;
    for m in &modules {
        last = Some(run(store.instantiate(m, |_, _, _| None)).unwrap());
    }
    let (saved, stream) = snapshot(&store);
    let mut policy = Policy::permissive();
    policy.set(Resource::VerifyWork, Limit::Finite(N * (source.len() + 64)));
    let mut copy = run(Store::restore(
        &host,
        policy,
        &saved,
        &modules,
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(copy.spent(), store.spent());
    let instance =
        run(copy.instantiate(&consumer, |s, _, name| s.export(last.unwrap(), name))).unwrap();
    assert_eq!(
        call(&mut copy, instance, "read", &[]).unwrap(),
        [Value::I32(42)]
    );
}

/// Distinct groups arriving in sorted order must not degenerate to
/// searching every earlier group. Failed imports must not publish types.
#[test]
fn distinct_type_restore() {
    const N: usize = 256;
    let host = Local::default();
    let modules: Vec<_> = (0..N)
        .map(|i| {
            let mut source = String::from("(module (type (func (param");
            for bit in (0..8).rev() {
                source.push_str(if i & (1 << bit) == 0 { " i32" } else { " i64" });
            }
            source.push_str("))))");
            parse(&host, &wat(&source), Limits::default()).unwrap()
        })
        .collect();
    let imports = parse(
        &host,
        &wat(r#"(module (import "" "missing" (func (param f32))))"#),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::permissive());
    let order: Vec<_> = modules.iter().collect();
    for module in &order {
        assert_eq!(
            run(store.instantiate(&imports, |_, _, _| None)),
            Err(Error::Unlinkable)
        );
        run(store.instantiate(module, |_, _, _| None)).unwrap();
    }
    let (saved, stream) = snapshot(&store);
    let mut policy = Policy::permissive();
    policy.set(Resource::VerifyWork, Limit::Finite(N * 320));
    let copy = run(Store::restore(
        &host,
        policy,
        &saved,
        &order,
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(copy.spent(), store.spent());
    assert_eq!(copy.live(), saved.memory);
}

/// An earlier canonical type may move between images, but an internal
/// recursive reference is relative to its own group. Neither aliasing nor
/// rebinding may collapse a different field mutability.
#[test]
fn recursive_group_identity() {
    let host = Local::default();
    let image = |prefix: &str, field: &str, body: &str| {
        let source = format!(
            r#"(module {prefix}
            (type $item (array i32))
            (rec (type $node (struct (field (ref null $node)) (field {field}))))
            {body})"#
        );
        parse(&host, &wat(&source), Limits::default()).unwrap()
    };
    let producer = image(
        "",
        "(ref null $item)",
        r#"(func (export "f") (param (ref null $node)))"#,
    );
    let import = r#"(import "m" "f" (func (param (ref null $node))))"#;
    let consumer = image("(type (func))", "(ref null $item)", import);
    let wrong = image("", "(mut (ref null $item))", import);
    let mut store = Store::new(&host, Policy::default());
    let first = run(store.instantiate(&producer, |_, _, _| None)).unwrap();
    let link = |s: &Store<'_, Local>, _: &str, name: &str| s.export(first, name);
    assert_eq!(run(store.instantiate(&wrong, link)), Err(Error::Unlinkable));
    run(store.instantiate(&consumer, link)).unwrap();
    run(store.instantiate(&producer, link)).unwrap();
    let (saved, stream) = snapshot(&store);
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&producer, &consumer, &producer],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(copy.spent(), store.spent());
    assert_eq!(run(copy.instantiate(&wrong, link)), Err(Error::Unlinkable));
    run(copy.instantiate(&consumer, link)).unwrap();
    assert_eq!(run(store.instantiate(&wrong, link)), Err(Error::Unlinkable));
    run(store.instantiate(&consumer, link)).unwrap();
    assert_eq!(copy.spent(), store.spent());
}

/// Recheck the names once per image, but reauthorize every host binding.
/// Alternating images defeats a one-entry cache; the first two instances
/// alias their second import without granting it any host authority.
#[test]
fn shared_import_names() {
    const N: usize = 64;
    let host = Local::default();
    let namespace = "λ".repeat(2_048);
    let field = "ω".repeat(2_048);
    let sources = ['a', 'b'].map(|tag| {
        wat(&format!(
            r#"(module
                (import "{tag}{namespace}" "x" (func))
                (import "y" "{tag}{field}" (func)))"#
        ))
    });
    let [a, b] = sources
        .each_ref()
        .map(|bytes| parse(&host, bytes, Limits::default()).unwrap());
    let modules: Vec<_> = [&a, &b].into_iter().cycle().take(N).collect();
    let mut store = Store::new(&host, Policy::permissive());
    for (i, module) in modules.iter().enumerate() {
        run(store.instantiate(module, |_, ns, _| {
            Some(if ns == "y" && i < 2 {
                Extern::Func(0)
            } else {
                Extern::Host(7)
            })
        }))
        .unwrap();
    }
    let (saved, stream) = snapshot(&store);
    let bytes = sources.iter().map(Vec::len).sum::<usize>();
    let restore = |work: usize, scratch: usize, deny: Option<usize>| {
        let mut policy = Policy::permissive();
        policy.set(Resource::VerifyWork, Limit::Finite(work));
        policy.set(Resource::MemoryBytes, Limit::Finite(saved.memory + scratch));
        let mut calls = 0;
        let result = run(Store::restore(
            &host,
            policy,
            &saved,
            &modules,
            &mut Reader(&stream.0),
            |owner, ns, name, key| {
                let i = owner.index();
                assert_eq!(i, if calls < 2 { calls } else { 1 + calls / 2 });
                let tag = b"ab"[i % 2];
                assert_eq!(key, 7);
                // Keep host work constant even for arbitrarily long names.
                if i < 2 || calls % 2 == 0 {
                    assert_eq!(
                        (ns.len(), ns.as_bytes()[0], name),
                        (namespace.len() + 1, tag, "x")
                    );
                } else {
                    assert_eq!(
                        (ns, name.len(), name.as_bytes()[0]),
                        ("y", field.len() + 1, tag)
                    );
                }
                calls += 1;
                (deny != Some(calls)).then_some(key)
            },
        ));
        (result, calls)
    };
    // The image comparison and UTF-8 checks are separate passes. Alias
    // verification must cost only a fixed amount per binding.
    let budget = 2 * bytes + 32 * N;
    // Allow space for four name pairs and their index even during growth.
    let scratch = 512;
    let (result, calls) = restore(budget, scratch, None);
    let copy = result.unwrap();
    assert_eq!(calls, 2 * N - 2);
    assert_eq!(copy.spent(), saved.fuel);
    assert_eq!(copy.live(), saved.memory);
    assert_eq!(
        copy.snapshot(&mut Reader(&stream.0)).unwrap().bytes,
        saved.bytes
    );
    let (denied, attempted) = restore(budget, scratch, Some(calls));
    assert_eq!(
        denied.err(),
        Some(SnapshotError::Runtime(Error::Unlinkable))
    );
    assert_eq!(attempted, calls);
    let (limited, _) = restore(bytes + 32 * N, scratch, None);
    assert_eq!(
        limited.err(),
        Some(SnapshotError::Runtime(Error::Limit(Resource::VerifyWork)))
    );
    // The four cached name pairs are scratch, not part of live guest state.
    let (no_scratch, attempted) = restore(budget, 0, None);
    assert_eq!(
        no_scratch.err(),
        Some(SnapshotError::Runtime(Error::Limit(Resource::MemoryBytes)))
    );
    assert_eq!(attempted, 0);
}

/// A private memory has no aliases. Restore checks its generation and
/// pending write range before making the native mirror available.
#[test]
fn mirror_metadata_is_checked_during_restore() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(r#"(module (memory (export "mem") 1))"#),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let memory = store.export(instance, "mem").unwrap();
    let len = store.memory(memory).unwrap().len();
    let id = willclimb::MirrorId::new(0, 0).unwrap();
    store
        .sync_memory(
            memory,
            id,
            len,
            willclimb::SyncDirection::Refresh,
            |_, _| Ok(()),
        )
        .unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let block = stream
        .0
        .iter()
        .position(|r| matches!(r, Saved::Bytes(b) if b.len() == len))
        .unwrap();
    for (owner, view, epoch, begin, end) in [
        (1, 0, 0, 0, 0),
        (usize::MAX, 0, 0, 0, 0),
        (0, 1, 0, 0, 0),
        (0, 0, 1, 0, 0),
        (0, 0, 0, 1, 0),
        (0, 0, 0, 0, len + 1),
    ] {
        let mut records = stream.0.clone();
        let metadata = [owner, view, epoch, len, begin, end].map(Saved::Count);
        records[block - metadata.len()..block].clone_from_slice(&metadata);
        let restored = run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(&records),
            |_, _, _, _| None,
        ));
        assert_eq!(restored.err(), Some(SnapshotError::Identity));
    }
}
