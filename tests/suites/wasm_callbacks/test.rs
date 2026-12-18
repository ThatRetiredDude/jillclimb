//! Adapter entries can reenter the same store without borrowing its stacks.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::Ordering::SeqCst;

use jillclimb_wasm_host::{Local, Reader, Stream, run, wat};
use willclimb::{
    Error, Extern, Limits, Policy, Reference, SnapshotError, Step, Store, Trap, Value,
    module::ValType, parse,
};

const MODULE: &str = include_str!("cases/module.wat");

/// An exception must stop at the innermost entry even if an outer Wasm frame
/// would catch it. Only resume can throw the same exception into that frame.
#[test]
fn reentry() {
    let host = Local::default();
    let module = parse(&host, &wat(MODULE), Limits::default()).unwrap();
    let mut s = Store::new(&host, Policy::default());
    let bind = |_: &Store<'_, Local>, _: &str, _: &str| Some(Extern::Host(1));
    let callback = run(s.begin_instantiate(&module, bind)).unwrap();
    let function = s.pending_call().unwrap();
    assert_eq!(callback, Step::Call { key: 1, function });
    assert_eq!(s.values().unwrap(), [Value::I32(10)]);
    assert_eq!(
        s.snapshot(&mut Stream::default()),
        Err(SnapshotError::Runtime(Error::InvalidState))
    );

    let Step::Instance(i) = run(s.resume(Ok(&[Value::I32(99)]))).unwrap() else {
        panic!("start did not finish")
    };
    assert_eq!(s.instance(i.index()), Ok(i));
    assert_eq!(s.global(s.export(i, "g").unwrap()), Ok(Value::I32(99)));
    assert_eq!(s.export_at(i, 0), Some(function));
    assert_eq!(s.function_index(function), Ok(0));
    assert_eq!(
        s.signature(function).unwrap(),
        (&[ValType::I32][..], &[ValType::I32][..])
    );

    let outer = s.export(i, "outer").unwrap();
    assert_eq!(run(s.begin_invoke(outer, &[])), Ok(callback));
    assert_eq!(s.values().unwrap(), [Value::I32(3)]);
    assert_eq!(
        run(s.begin_instantiate(&module, |_, _, _| None)),
        Err(Error::Unlinkable)
    );
    assert_eq!(
        run(s.begin_invoke(s.export(i, "trap").unwrap(), &[])),
        Err(Error::Trap(Trap::Unreachable))
    );
    assert_eq!(
        run(s.begin_invoke(s.export(i, "tail").unwrap(), &[])),
        Ok(callback)
    );
    assert_eq!(s.values().unwrap(), [Value::I32(8)]);
    assert_eq!(run(s.resume(Ok(&[Value::I32(7)]))), Ok(Step::Return));
    assert_eq!(s.values().unwrap(), [Value::I32(7)]);
    for bad in [&[][..], &[Value::I64(0)]] {
        assert_eq!(
            run(s.begin_invoke(function, &[Value::I32(0)])),
            Ok(callback)
        );
        assert_eq!(run(s.resume(Ok(bad))), Err(Error::Argument));
    }
    let err = run(s.begin_invoke(s.export(i, "throw").unwrap(), &[])).unwrap_err();
    let Error::Exception(id) = err else {
        panic!("unexpected trap")
    };
    let tag = s.export(i, "tag").unwrap();
    assert_eq!(s.signature(tag).unwrap().0, [ValType::I32]);
    assert_eq!(
        s.exception_payload(id).unwrap(),
        (tag, &[Value::I32(40)][..])
    );
    assert_eq!(s.pending_call(), Ok(function));
    assert_eq!(run(s.resume(Err(err))), Ok(Step::Return));
    assert_eq!(s.values().unwrap(), [Value::I32(42)]);
    assert_eq!(run(s.resume(Ok(&[]))), Err(Error::Argument));
    assert_eq!(host.calls.load(SeqCst), 0);
}

/// Discard only an interrupted nested entry. An impossible depth must
/// not alter the pending call, and the outer frame can still resume.
#[test]
fn abandon_nested_entry() {
    let host = Local::default();
    let module = parse(&host, &wat(MODULE), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| Some(Extern::Host(1)))).unwrap();
    let outer = store.export(i, "outer").unwrap();
    let inner = store.export(i, "tail").unwrap();
    let call = run(store.begin_invoke(outer, &[])).unwrap();
    let base = store.suspension_depth();
    assert_eq!(base, 1);
    assert_eq!(run(store.begin_invoke(inner, &[])), Ok(call));
    assert_eq!(store.abandon_to(3), Err(Error::Argument));
    assert_eq!(store.suspension_depth(), 2);
    store.abandon_to(base).unwrap();
    assert_eq!(store.suspension_depth(), base);
    assert_eq!(run(store.resume(Ok(&[Value::I32(40)]))), Ok(Step::Return));
    assert_eq!(store.values().unwrap(), [Value::I32(42)]);
    assert_eq!(store.suspension_depth(), 0);
}

/// External mutations observe types, bounds and invalidation on grow(0).
/// Snapshots retain adapter credit, typed handles and memory generations.
#[test]
fn external_state() {
    let host = Local::default();
    let module = parse(&host, &wat(MODULE), Limits::default()).unwrap();
    let global = parse(
        &host,
        &wat(include_str!("cases/external_state.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut s = Store::new(&host, Policy::default());
    run(s.charge(96, 31)).unwrap();
    run(s.charge(1, 0)).unwrap();
    assert_eq!((s.spent(), s.live()), (97, 31));
    let i = run(s.instantiate(&module, |_, _, _| Some(Extern::Host(1)))).unwrap();
    let tag = s.export(i, "tag").unwrap();
    let mem = s.export(i, "mem").unwrap();
    let tab = s.export(i, "tab").unwrap();
    let g = s.export(i, "g").unwrap();
    let null = Value::Ref(Reference::Null);
    assert!(!s.memory_type(mem).unwrap().wide);
    s.memory_mut(mem).unwrap()[0] = 42;
    run(s.invoke(s.export(i, "grow").unwrap(), &[])).unwrap();
    assert_eq!(run(s.memory_grow(mem, 0)), Ok(Value::I32(1)));
    assert_eq!(run(s.memory_grow(mem, 1)), Ok(Value::I32(-1)));
    assert_eq!(s.memory_epoch(mem), Ok(2));
    assert_eq!(s.table_type(tab).unwrap().2, 1);
    assert_eq!(
        run(s.table_set(tab, 0, Value::I32(0))),
        Err(Error::Argument)
    );
    assert_eq!(
        run(s.table_set(tab, 1, null)),
        Err(Error::Trap(Trap::TableBounds))
    );
    assert_eq!(s.table_get(tab, 1), Err(Error::Trap(Trap::TableBounds)));
    assert_eq!(run(s.table_grow(tab, 2, null)), Ok(Value::I32(-1)));
    assert_eq!(run(s.table_grow(tab, 1, null)), Ok(Value::I32(1)));
    let f = Value::Ref(Reference::Func(0));
    run(s.table_set(tab, 1, f)).unwrap();
    assert_eq!(s.table_get(tab, 1), Ok(f));
    assert!(s.global_type(g).unwrap().mutable);
    assert_eq!(run(s.global_set(g, null)), Err(Error::Argument));
    run(s.global_set(g, Value::I32(42))).unwrap();
    assert_eq!(run(s.wrap_extern(Reference::Func(0))), Err(Error::Argument));
    let ext = run(s.wrap_extern(Reference::I31(11))).unwrap();
    let Reference::InternalExtern(idx) = ext else {
        panic!("expected wrapper")
    };
    assert_eq!(s.internal_extern(idx), Ok(Reference::I31(11)));
    assert_eq!(
        run(s.new_global(&global, Value::I32(0))),
        Err(Error::Argument)
    );
    let imm = run(s.new_global(&global, Value::Ref(ext))).unwrap();
    assert_eq!(run(s.global_set(imm, null)), Err(Error::Argument));
    assert_eq!(run(s.new_global(&module, null)), Err(Error::Argument));
    assert_eq!(run(s.exception(tag, &[])), Err(Error::Argument));
    assert_eq!(run(s.exception(tag, &[null])), Err(Error::Argument));
    let id = run(s.exception(tag, &[Value::I32(5)])).unwrap();
    run(s.begin_invoke(s.export(i, "outer").unwrap(), &[])).unwrap();
    assert_eq!(run(s.resume(Err(Error::Exception(id)))), Ok(Step::Return));
    assert_eq!(s.values().unwrap(), [Value::I32(7)]);

    let mut stream = Stream::default();
    let checkpoint = s.snapshot(&mut stream).unwrap();
    let s = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &[&module, &global],
        &mut Reader(&stream.0),
        |_, _, _, k| Some(k),
    ))
    .unwrap();
    assert_eq!(s.live(), checkpoint.memory);
    assert_eq!(s.retained(), 31);
    assert_eq!(
        s.sources().collect::<Vec<_>>(),
        [module.view().bytes, global.view().bytes]
    );
    assert_eq!(s.signature(g).err(), Some(Error::Argument));
    assert_eq!(s.owner(tab).unwrap().bytes, module.view().bytes);
    assert_eq!(s.spent(), checkpoint.fuel);
    assert_eq!(s.memory_epoch(mem), Ok(2));
    assert_eq!(s.memory(mem).unwrap()[0], 42);
    assert_eq!(s.global(imm), Ok(Value::Ref(ext)));
}

/// A host cannot turn an external of the wrong kind into typed authority.
#[test]
fn kinds() {
    let host = Local::default();
    let mut s = Store::new(&host, Policy::default());
    let f = Extern::Host(0);
    let null = Value::Ref(Reference::Null);
    let err = Some(Error::Argument);
    assert_eq!(s.instance(0).err(), err);
    assert_eq!(s.owner(f).err(), err);
    assert_eq!(s.function_index(f).err(), err);
    assert_eq!(s.signature(f).err(), err);
    assert_eq!(s.pending_call().err(), err);
    assert_eq!(s.global_type(f).err(), err);
    assert_eq!(run(s.global_set(f, null)).err(), err);
    assert_eq!(s.table_type(f).err(), err);
    assert_eq!(s.table_get(f, 0).err(), err);
    assert_eq!(run(s.table_set(f, 0, null)).err(), err);
    assert_eq!(s.memory_type(f).err(), err);
    assert_eq!(s.memory_epoch(f).err(), err);
    assert_eq!(s.memory_mut(f).err(), err);
    assert_eq!(run(s.memory_grow(f, 0)).err(), err);
    assert_eq!(run(s.exception(f, &[])).err(), err);
    assert_eq!(run(s.wrap_extern(Reference::I31(1))).err(), err);
}

/// Legacy handlers discard the interrupted operands, select by tag, and
/// preserve payloads through delegation and rethrow across a call.
#[test]
fn legacy_handlers() {
    let source = wat(include_str!("cases/legacy_handlers.raw.wat"));
    let host = Local::default();
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    for name in ["test", "normal"] {
        let f = store.export(instance, name).unwrap();
        assert_eq!(run(store.invoke(f, &[])).unwrap(), [Value::I32(42)]);
    }
}

/// Rethrow takes identity from the addressed catch but unwinds from the
/// current location. A nested handler can catch an import's exception again.
#[test]
fn rethrow_imported_exception() {
    let bytes = wat(include_str!("cases/rethrow_imported_exception.raw.wat"));
    let host = Local::default();
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| Some(Extern::Host(1)))).unwrap();
    let f = store.export(instance, "f").unwrap();
    let tag = store.export(instance, "tag").unwrap();
    let id = run(store.exception(tag, &[Value::I32(21)])).unwrap();
    assert!(matches!(
        run(store.begin_invoke(f, &[])),
        Ok(Step::Call { key: 1, .. })
    ));
    assert_eq!(
        run(store.resume(Err(Error::Exception(id)))),
        Ok(Step::Return)
    );
    assert_eq!(store.values().unwrap(), [Value::I32(42)]);
}

/// Rethrow must identify a catch, delegate counts outside its own try
/// and every arm must consume its inputs and leave the declared results.
#[test]
fn invalid_legacy_handlers() {
    for source in [
        include_str!("cases/rethrow_in_try.raw.wat"),
        include_str!("cases/rethrow_in_block.raw.wat"),
        include_str!("cases/delegate_out_of_range.wat"),
        include_str!("cases/unconsumed_tag.raw.wat"),
        include_str!("cases/catch_after_catch_all.raw.wat"),
        include_str!("cases/delegate_after_catch_all.wat"),
        include_str!("cases/catch_in_block.wat"),
    ] {
        let bytes = wat(source);
        assert!(parse(&Local::default(), &bytes, Limits::default()).is_err());
    }
}
