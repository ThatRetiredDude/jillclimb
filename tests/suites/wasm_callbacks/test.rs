//! Adapter entries can reenter the same store without borrowing its stacks.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::Ordering::SeqCst;

use jillclimb_wasm_host::{Damage, Local, Reader, Stream, run, wat};
use willclimb::{
    CallbackError, Error, Extern, Growth, HostRef, I31, Limits, Operand, Policy, SignatureEntry,
    SnapshotError, Step, Store, Trap, TypeEntry, Value, module::ValType, parse,
};

const MODULE: &str = include_str!("cases/module.wat");

fn import(step: &Step) -> &willclimb::Callback {
    let Step::Call(call) = step else {
        panic!("expected host call")
    };
    assert_eq!(call.key(), 1);
    call
}

fn ticket(step: &Step) -> &willclimb::Suspension {
    import(step).suspension()
}

/// Retry in the same import batch must not revive a refused callback.
#[test]
fn refused_callback_grant() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/retained_write.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let first = run(store.instantiate(&module, |s, _, _| s.grant_host(17))).unwrap();
    let second = run(store.instantiate(&module, |s, _, _| s.grant_host(23))).unwrap();
    let refused = store.grant_export(first, "host").unwrap().unwrap();
    let accepted = store.grant_export(second, "host").unwrap().unwrap();

    let mut imports = run(store.imports(&module)).unwrap();
    host.faults().next = Some(Damage::HideAppend);
    assert_eq!(imports.external(refused), Err(Error::InvalidState));
    imports.external(accepted).unwrap();
    let Step::Instance(linked) = run(imports.finish().unwrap().link()).unwrap() else {
        panic!("expected linked instance")
    };
    let entry = store.entry(linked, "write").unwrap();
    let Step::Call(call) = run(store.begin_invoke(entry, &[])).unwrap() else {
        panic!("expected host call")
    };
    assert_eq!(call.key(), 23);
    let reply = store.reply_to(call.suspension()).unwrap();
    assert_eq!(run(reply.resume(Ok(&[]))), Ok(Step::Return));
    let global = store.global_entry(linked, "g").unwrap();
    assert_eq!(store.global(global), Ok(Value::I32(99)));
}

/// An exception must stop at the innermost entry even if an outer Wasm frame
/// would catch it. Only resume can throw the same exception into that frame.
#[test]
fn reentry() {
    let host = Local::default();
    let module = parse(&host, &wat(MODULE), Limits::default()).unwrap();
    let mut s = Store::new(&host, Policy::default());
    let callback = run(s.begin_instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let function = s.pending_call().unwrap();
    assert_eq!(import(&callback).function(), function);
    let import_type = SignatureEntry::Callback(import(&callback));
    assert_eq!(s.signature(import_type).unwrap().1, [ValType::I32]);
    assert_eq!(
        s.arguments(import(&callback)).unwrap().raw(),
        [Value::I32(10)]
    );
    assert_eq!(
        s.snapshot(&mut Stream::default()),
        Err(SnapshotError::Runtime(Error::InvalidState))
    );

    let Step::Instance(i) = run(s
        .reply_to(ticket(&callback))
        .unwrap()
        .resume(Ok(&[Value::I32(99)])))
    .unwrap() else {
        panic!("start did not finish")
    };
    assert_eq!(s.instance(i.index()), Ok(i));
    assert_eq!(
        s.global(s.global_entry(i, "g").unwrap()),
        Ok(Value::I32(99))
    );
    assert_eq!(s.signature(import_type), Err(Error::Argument));
    assert_eq!(s.export_at(i, 0), Ok(Extern::Func(function)));
    let nested_entry = s.entry(i, "callback").unwrap();
    assert_eq!(s.function_index(nested_entry), Ok(0));
    assert_eq!(
        s.signature(SignatureEntry::Func(nested_entry)).unwrap(),
        (&[ValType::I32][..], &[ValType::I32][..])
    );

    let outer = s.entry(i, "outer").unwrap();
    let original = run(s.begin_invoke(outer, &[])).unwrap();
    assert_eq!(s.pending_call(), Ok(function));
    // A short operand view cannot erase a pending callback's argument.
    host.faults().shift_on_length = Some(2);
    let shortened = s.arguments(import(&original));
    host.faults().shift_on_length = None;
    assert_eq!(shortened, Err(Error::InvalidState));
    assert_eq!(
        s.arguments(import(&original)).unwrap().raw(),
        [Value::I32(3)]
    );
    assert_eq!(
        run(s.begin_instantiate(&module, |_, _, _| None)),
        Err(Error::Unlinkable)
    );
    assert_eq!(
        run(s.begin_invoke(s.entry(i, "trap").unwrap(), &[])),
        Err(Error::Trap(Trap::Unreachable))
    );
    let tail = run(s.begin_invoke(s.entry(i, "tail").unwrap(), &[])).unwrap();
    assert_eq!(
        run(s.begin_invoke(nested_entry, &[Value::F32(0)])),
        Err(Error::Argument)
    );
    assert_eq!(s.value(0), Ok(Value::I32(8)));
    assert_eq!(s.pending_call(), Ok(function));
    assert_eq!(s.arguments(import(&original)), Err(Error::Argument));
    assert_eq!(s.arguments(import(&tail)).unwrap().raw(), [Value::I32(8)]);
    assert_eq!(
        run(s
            .reply_to(ticket(&tail))
            .unwrap()
            .resume(Ok(&[Value::I32(7)]))),
        Ok(Step::Return)
    );
    assert_eq!(s.values().unwrap().raw(), [Value::I32(7)]);
    // The interrupted call still owns 3 even when the last step returned 7.
    assert_eq!(s.pending_call(), Ok(function));
    assert_eq!(
        s.arguments(import(&original)).unwrap().raw(),
        [Value::I32(3)]
    );
    assert_eq!(s.argument(import(&original), 0), Ok(Value::I32(3)));
    assert_eq!(s.argument(import(&original), 1), Err(Error::Argument));
    assert_eq!(s.arguments(import(&tail)), Err(Error::Argument));
    // Wrong arity must leave both suspended calls and their arguments intact.
    let nested = run(s.begin_invoke(nested_entry, &[Value::I32(0)])).unwrap();
    let before = (s.spent(), s.live());
    for bad in [&[][..], &[Value::I32(1), Value::I32(2)]] {
        assert_eq!(
            run(s.reply_to(ticket(&nested)).unwrap().resume(Ok(bad))),
            Err(Error::Argument)
        );
        assert_eq!(s.suspension_depth(), 2);
        assert_eq!((s.spent(), s.live()), before);
        assert_eq!(s.values().unwrap().raw(), [Value::I32(0)]);
    }
    assert_eq!(
        run(s
            .reply_to(ticket(&nested))
            .unwrap()
            .resume(Ok(&[Value::I32(4)]))),
        Ok(Step::Return)
    );
    assert_eq!(s.values().unwrap().raw(), [Value::I32(4)]);

    // A mistyped reply preserves both calls. Abandon only the inner one.
    let nested = run(s.begin_invoke(nested_entry, &[Value::I32(0)])).unwrap();
    assert_eq!(s.pending_call(), Ok(function));
    assert_eq!(
        run(s
            .reply_to(ticket(&nested))
            .unwrap()
            .resume(Ok(&[Value::I64(0)]))),
        Err(Error::Argument)
    );
    assert_eq!(s.suspension_depth(), 2);
    assert_eq!(s.values().unwrap().raw(), [Value::I32(0)]);
    s.abandon(ticket(&nested)).unwrap();
    assert_eq!(s.arguments(import(&nested)), Err(Error::Argument));
    assert_eq!(
        s.arguments(import(&original)).unwrap().raw(),
        [Value::I32(3)]
    );
    assert_eq!(s.suspension_depth(), 1);
    // The host cannot obtain a throwable handle for a missing guest exception.
    let missing = willclimb::ExceptionId(usize::MAX);
    assert_eq!(s.restored_exception(missing), Err(Error::Argument));
    assert_eq!(
        s.tag_entry(i, "callback"),
        Err(willclimb::ExportError::WrongKind)
    );
    let err = run(s.begin_invoke(s.entry(i, "throw").unwrap(), &[])).unwrap_err();
    let Error::Exception(id) = err else {
        panic!("unexpected trap")
    };
    assert_eq!(id.value().reference().unwrap().as_exception(), Some(id));
    assert_eq!(s.restored_exception(id.id()), Err(Error::Argument));
    let tag = s.export(i, "tag").unwrap().tag().unwrap();
    assert_eq!(
        s.signature(SignatureEntry::Tag(s.tag_entry(i, "tag").unwrap()))
            .unwrap()
            .0,
        [ValType::I32]
    );
    assert_eq!(
        s.exception_payload(id)
            .map(|(tag, v)| (tag, v.iter().collect::<Vec<_>>()))
            .unwrap(),
        (tag, vec![Value::I32(40)])
    );
    assert_eq!(s.pending_call(), Ok(function));
    assert_eq!(
        run(s
            .reply_to(ticket(&original))
            .unwrap()
            .resume(Err(CallbackError::Exception(id)))),
        Ok(Step::Return)
    );
    assert_eq!(s.values().unwrap().raw(), [Value::I32(42)]);
    assert!(matches!(
        s.reply_to(ticket(&original)),
        Err(Error::Argument)
    ));
    assert_eq!(host.calls.load(SeqCst), 0);
}

/// A short loan during entry cannot strand a suspension without its ticket.
#[test]
fn callback_ticket_survives_short_loans() {
    let host = Local::default();
    let module = parse(&host, &wat(MODULE), Limits::default()).unwrap();
    for skip in 0.. {
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
        let entry = store.entry(i, "tail").unwrap();
        // Shorten successive one-row reads through the first suspension.
        host.faults().short_read = Some((1, skip));
        let result = run(store.begin_invoke(entry, &[]));
        if host.faults().short_read.is_none() {
            if result.is_err() {
                assert_eq!(store.suspension_depth(), 0);
            }
            continue;
        }
        // A short loan after issuance refuses selection, but the ticket
        // survives and can release the store for checkpointing.
        let step = result.unwrap();
        assert!(matches!(
            store.reply_to(ticket(&step)),
            Err(Error::InvalidState)
        ));
        store.abandon(ticket(&step)).unwrap();
        store.snapshot(&mut Stream::default()).unwrap();
        break;
    }
}

/// Discard only an interrupted nested entry. A short host view must
/// not alter the pending call, and the outer frame can still resume.
#[test]
fn abandon_nested_entry() {
    let host = Local::default();
    let module = parse(&host, &wat(MODULE), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let outer = store.entry(i, "outer").unwrap();
    let inner = store.entry(i, "tail").unwrap();
    let call = run(store.begin_invoke(outer, &[])).unwrap();
    let base = store.suspension_depth();
    assert_eq!(base, 1);
    let nested = run(store.begin_invoke(inner, &[])).unwrap();
    assert_ne!(nested, call);
    // A short view must not let the outer caller answer the inner call.
    host.faults().shift_on_length = Some(2);
    let early = store.reply_to(ticket(&call));
    host.faults().shift_on_length = None;
    assert!(matches!(early, Err(Error::InvalidState)));
    // Both entries call the same import. Replying with 40 here would
    // silently return 40 from the inner tail call and strand the outer.
    assert!(matches!(
        store.reply_to(ticket(&call)),
        Err(Error::Argument)
    ));
    store.reply_to(ticket(&nested)).unwrap();
    assert_eq!(store.values().unwrap().raw(), [Value::I32(8)]);
    host.faults().shift_on_length = Some(2);
    let early = store.abandon(ticket(&call));
    host.faults().shift_on_length = None;
    assert_eq!(early, Err(Error::InvalidState));
    assert_eq!(store.suspension_depth(), 2);
    // A cancelled writable loan cannot revoke either ticket.
    let balances = (store.spent(), store.live());
    host.faults().cancel_write = Some((2, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(store.abandon(ticket(&call)), Err(Error::Cancelled));
    host.cancelled.store(false, SeqCst);
    assert_eq!(store.suspension_depth(), 2);
    assert_eq!((store.spent(), store.live()), balances);
    assert_eq!(
        store.arguments(import(&nested)).unwrap().raw(),
        [Value::I32(8)]
    );
    // A trap reply leaves all arguments live if retirement is cancelled.
    host.faults().cancel_write = Some((2, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(
        run(store
            .reply_to(ticket(&nested))
            .unwrap()
            .resume(Err(CallbackError::Trap(Trap::Unreachable)))),
        Err(Error::Cancelled)
    );
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(
        store.arguments(import(&nested)).unwrap().raw(),
        [Value::I32(8)]
    );
    // Reply replacement removes the arguments before retiring the ticket.
    // A cancelled retirement must still allow abandonment and outer reentry.
    host.faults().cancel_write = Some((2, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(
        run(store
            .reply_to(ticket(&nested))
            .unwrap()
            .resume(Ok(&[Value::I32(9)]))),
        Err(Error::Cancelled)
    );
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(store.suspension_depth(), 2);
    assert!(matches!(
        store.reply_to(ticket(&nested)),
        Err(Error::InvalidState)
    ));
    // Rejected reentry must not close the only remaining recovery path.
    assert_eq!(
        run(store.begin_invoke(inner, &[])),
        Err(Error::InvalidState)
    );
    store.abandon(ticket(&nested)).unwrap();
    // Even a stale cancellation must report the stop on the loan that
    // checks its ticket. The remaining caller is still answerable.
    host.faults().cancel_read = Some((1, 0, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(store.abandon(ticket(&nested)), Err(Error::Cancelled));
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(store.abandon(ticket(&nested)), Err(Error::Argument));
    assert_eq!(store.suspension_depth(), base);
    // Cancellation can arrive after selecting a reply but before polling it.
    let future = store
        .reply_to(ticket(&call))
        .unwrap()
        .resume(Ok(&[Value::I32(40)]));
    host.cancelled.store(true, SeqCst);
    assert_eq!(run(future), Err(Error::Cancelled));
    host.cancelled.store(false, SeqCst);
    assert_eq!(store.suspension_depth(), base);
    assert_eq!(
        run(store
            .reply_to(ticket(&call))
            .unwrap()
            .resume(Ok(&[Value::I32(40)]))),
        Ok(Step::Return)
    );
    assert_eq!(store.values().unwrap().raw(), [Value::I32(42)]);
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
    let (mut s, payer) = Store::with_retention(&host, Policy::default()).unwrap();
    run(s.admit_retention(&payer, 96, 31))
        .unwrap()
        .publish(|| Ok(()))
        .unwrap();
    run(s.charge(1)).unwrap();
    assert_eq!((s.spent(), s.live()), (97, 31));
    let i = run(s.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let tag = s.tag_entry(i, "tag").unwrap();
    let mem = s.memory_entry(i, "mem").unwrap();
    let tab = s.table_entry(i, "tab").unwrap();
    let g = s.global_entry(i, "g").unwrap();
    let null = Value::Ref(willclimb::HostRef::NULL);
    assert!(!s.memory_type(mem).unwrap().wide());
    s.memory_mut(mem).unwrap()[0] = 42;
    run(s.invoke(s.entry(i, "grow").unwrap(), &[])).unwrap();
    assert_eq!(run(s.memory_grow(mem, 0)), Ok(Growth::Previous(1)));
    assert_eq!(run(s.memory_grow(mem, 1)), Ok(Growth::Refused));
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
    assert_eq!(run(s.table_grow(tab, 2, null)), Ok(Growth::Refused));
    assert_eq!(run(s.table_grow(tab, 1, null)), Ok(Growth::Previous(1)));
    let f = s.entry(i, "callback").unwrap().value();
    run(s.table_set(tab, 1, f)).unwrap();
    assert_eq!(s.table_get(tab, 1), Ok(f));
    assert!(s.global_type(g).unwrap().mutable());
    assert_eq!(run(s.global_set(g, null)), Err(Error::Argument));
    run(s.global_set(g, Value::I32(42))).unwrap();
    let idx = run(s.wrap_extern(HostRef::i31(I31::from_i32(11)))).unwrap();
    let ext = idx.reference();
    assert_eq!(s.internal_extern(idx), Ok(HostRef::i31(I31::from_i32(11))));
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
    let outer = run(s.begin_invoke(s.entry(i, "outer").unwrap(), &[])).unwrap();
    assert_eq!(
        run(s
            .reply_to(ticket(&outer))
            .unwrap()
            .resume(Err(CallbackError::Exception(id)))),
        Ok(Step::Return)
    );
    assert_eq!(s.values().unwrap().raw(), [Value::I32(7)]);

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
        s.sources().unwrap().collect::<Vec<_>>(),
        [
            (module.metadata().unwrap().view().bytes, None),
            (global.metadata().unwrap().view().bytes, None)
        ]
    );
    assert_eq!(s.global(g), Err(Error::Argument));
    assert_eq!(s.table_get(tab, 1), Err(Error::Argument));
    assert_eq!(s.global(imm), Err(Error::Argument));
    let i = s.instance(i.index()).unwrap();
    let g = s.global_entry(i, "g").unwrap();
    let tab = s.table_entry(i, "tab").unwrap();
    let imm = s.global_entry(s.instance(1).unwrap(), "created").unwrap();
    assert_eq!(s.global(g), Ok(Value::I32(42)));
    assert_eq!(
        s.owner(TypeEntry::Table(tab)).unwrap().bytes,
        module.metadata().unwrap().view().bytes
    );
    assert_eq!(s.spent(), checkpoint.fuel);
    assert_eq!(s.memory_epoch(mem), Err(Error::Argument));
    let mem = s
        .memory_entry(s.instance(i.index()).unwrap(), "mem")
        .unwrap();
    assert_eq!(s.memory_epoch(mem), Ok(2));
    assert_eq!(s.memory(mem).unwrap()[0], 42);
    let rebound = s.global(imm).unwrap().reference().unwrap();
    assert_ne!(ext, rebound);
    assert_eq!(ext.raw(), rebound.raw());
    assert_eq!(s.internal_extern(idx), Err(Error::Argument));
    assert_eq!(
        s.internal_extern(rebound.as_wrapped().unwrap()),
        Ok(HostRef::i31(I31::from_i32(11)))
    );
}

/// A host cannot turn an external of the wrong kind into typed authority.
#[test]
fn kinds() {
    let host = Local::default();
    let mut s = Store::new(&host, Policy::default());
    let f = Extern::Global(willclimb::GlobalAddr(0));
    let err = Some(Error::Argument);
    assert_eq!(s.instance(0).err(), err);
    assert_eq!(s.pending_call().err(), err);
    assert_eq!(f.func(), None);
    assert_eq!(Extern::Func(willclimb::FuncAddr(0)).global(), None);
    assert_eq!(f.table(), None);
    assert_eq!(f.memory(), None);
    assert_eq!(f.tag(), None);

    assert_eq!(
        run(s.wrap_extern(HostRef::i31(I31::from_i32(1)))).err(),
        err
    );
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
    for name in ["test", "normal", "caught_branch"] {
        let f = store.entry(instance, name).unwrap();
        assert_eq!(run(store.invoke(f, &[])).unwrap().raw(), [Value::I32(42)]);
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
    let instance = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let f = store.entry(instance, "f").unwrap();
    let tag = store.tag_entry(instance, "tag").unwrap();
    let id = run(store.exception(tag, &[Value::I32(21)])).unwrap();
    let call = run(store.begin_invoke(f, &[])).unwrap();
    assert_eq!(
        run(store
            .reply_to(ticket(&call))
            .unwrap()
            .resume(Err(CallbackError::Exception(id)))),
        Ok(Step::Return)
    );
    assert_eq!(store.values().unwrap().raw(), [Value::I32(42)]);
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

/// Abandoned and failed reservations preserve both memory balances.
#[test]
fn retention_commits_only_on_success() {
    let host = Local::default();
    let (mut s, payer) = Store::with_retention(&host, Policy::default()).unwrap();
    // Even an idle peer on the same host cannot add bytes absent from this adapter's snapshot.
    let (_, peer) = Store::with_retention(&host, Policy::default()).unwrap();
    assert!(matches!(
        run(s.admit_retention(&peer, 1, 1)),
        Err(Error::InvalidState)
    ));
    assert_eq!((s.spent(), s.live(), s.retained()), (0, 0, 0));
    run(s.admit_retention(&payer, 1, 2))
        .unwrap()
        .publish(|| Ok(()))
        .unwrap();
    let _ = run(s.admit_retention(&payer, 1, 3)).unwrap();
    assert_eq!(
        run(s.admit_retention(&payer, 1, 4))
            .unwrap()
            .publish(|| Err(Error::Allocation)),
        Err(Error::Allocation)
    );
    assert!(matches!(
        run(s.admit_retention(&payer, 1, usize::MAX)),
        Err(Error::Overflow)
    ));
    run(s.admit_retention(&payer, 0, 0))
        .unwrap()
        .publish(|| Ok(()))
        .unwrap();
    assert_eq!((s.spent(), s.live(), s.retained()), (3, 2, 2));
}

/// A grant does not authorize publication after the paying host stops.
#[test]
fn retention_after_cancellation() {
    let host = Local::default();
    let (mut s, payer) = Store::with_retention(&host, Policy::default()).unwrap();
    let grant = run(s.admit_retention(&payer, 1, 2)).unwrap();
    host.cancelled.store(true, SeqCst);
    let mut installed = false;
    let result = grant.publish(|| {
        installed = true;
        Ok(())
    });
    assert_eq!(result, Err(Error::Cancelled));
    assert!(!installed);
    assert_eq!((s.spent(), s.live(), s.retained()), (1, 0, 0));

    // Once installation succeeds, even a concurrent stop must keep its charge.
    host.cancelled.store(false, SeqCst);
    run(s.admit_retention(&payer, 1, 2))
        .unwrap()
        .publish(|| {
            host.cancelled.store(true, SeqCst);
            Ok(())
        })
        .unwrap();
    assert_eq!((s.spent(), s.live(), s.retained()), (2, 2, 2));
}

/// Neither a valid prefix nor a mistyped later result can overwrite a
/// suspended import's arguments. Retry uses the original ticket exactly once.
#[test]
fn retry_mistyped_results() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/retry_mistyped_results.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let entry = store.entry(instance, "pair").unwrap();
    let call = run(store.begin_invoke(entry, &[Value::I32(17)])).unwrap();
    let before = (store.spent(), store.live());
    for bad in [
        [Value::I64(99), Value::I64(42)],
        [Value::I32(99), Value::I32(42)],
    ] {
        assert_eq!(
            run(store.reply_to(ticket(&call)).unwrap().resume(Ok(&bad))),
            Err(Error::Argument)
        );
        assert_eq!(store.suspension_depth(), 1);
        assert_eq!(store.values().unwrap().raw(), [Value::I32(17)]);
        assert_eq!((store.spent(), store.live()), before);
    }
    assert_eq!(
        run(store
            .reply_to(ticket(&call))
            .unwrap()
            .resume(Ok(&[Value::I64(41), Value::I32(42)]))),
        Ok(Step::Return)
    );
    assert_eq!(
        store.values().unwrap().raw(),
        [Value::I64(41), Value::I32(42)]
    );
    assert!(matches!(
        store.reply_to(ticket(&call)),
        Err(Error::Argument)
    ));
}

/// A same-store reference still has to match the declared heap type and
/// nullability. A correct function reference can retry the pending call.
#[test]
fn retry_typed_reference() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/retry_typed_reference.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let pick = store.entry(instance, "pick").unwrap();
    let target = store.entry(instance, "target").unwrap().value();
    let call = run(store.begin_invoke(pick, &[])).unwrap();
    for invalid in [
        Value::Ref(HostRef::NULL),
        Value::Ref(HostRef::external(0)),
        pick.value(),
    ] {
        assert_eq!(
            run(store
                .reply_to(ticket(&call))
                .unwrap()
                .resume(Ok(&[invalid]))),
            Err(Error::Argument)
        );
        assert_eq!(store.suspension_depth(), 1);
    }
    assert_eq!(
        run(store.reply_to(ticket(&call)).unwrap().resume(Ok(&[target]))),
        Ok(Step::Return)
    );
    assert_eq!(store.value(0), Ok(target));
}

/// Wrong arity aborts an entry. A streamed stop requires recovery from the last checkpoint.
#[test]
fn direct_reply_arity() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/direct_reply_arity.wat")),
        Limits::default(),
    )
    .unwrap();
    // The second result cannot clear a stop while validating the first.
    for skip in 0.. {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |s, _, _| s.grant_host(5))).unwrap();
        let pair = store.entry(instance, "pair").unwrap();
        host.faults().resume_read = Some(std::sync::Arc::clone(&host.cancelled));
        host.faults().cancel_read = Some((2, skip, std::sync::Arc::clone(&host.cancelled)));
        let result = run(store.invoke(pair, &[])).err();
        let stopped = host.faults().cancel_read.take().is_none();
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        if !stopped {
            assert!(skip > 0);
            assert_eq!(result, None);
            break;
        }
        assert_eq!(result, Some(Error::Cancelled));
    }
    let mut store = Store::new(&host, Policy::default());
    for key in [8, 3, 4, 5] {
        let instance = run(store.instantiate(&module, |s, _, _| s.grant_host(key))).unwrap();
        let pair = store.entry(instance, "pair").unwrap();
        if key == 5 {
            assert_eq!(
                run(store.invoke(pair, &[])).unwrap().raw(),
                [Value::I32(42), Value::I64(43)]
            );
        } else if key == 8 {
            let before = (store.spent(), store.live());
            let mut stream = Stream::default();
            let saved = store.snapshot(&mut stream).unwrap();
            assert_eq!(run(store.invoke(pair, &[])), Err(Error::Cancelled));
            assert_eq!(host.calls.load(SeqCst), 1);
            assert_eq!(store.values(), Err(Error::InvalidState));
            store = run(Store::restore(
                &host,
                Policy::default(),
                &saved,
                &[&module],
                &mut Reader(&stream.0),
                |_, _, _, key| Some(key),
            ))
            .unwrap();
            assert_eq!((store.spent(), store.live()), before);
        } else {
            assert_eq!(run(store.invoke(pair, &[])), Err(Error::Argument));
            assert!(store.values().unwrap().raw().is_empty());
        }
    }
}

/// A host that discards the caller along with the selected suspension
/// must not report a normal return or allow a checkpoint of the lost call.
#[test]
fn destructive_reply_rollback() {
    let host = Local::default();
    let module = parse(&host, &wat(MODULE), Limits::default()).unwrap();
    for resume in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
        let f = store.entry(i, "tail").unwrap();
        let outer = run(store.begin_invoke(f, &[])).unwrap();
        let inner = run(store.begin_invoke(f, &[])).unwrap();
        assert_ne!(inner, outer);
        let before = (store.spent(), store.live());
        host.faults().next = Some(Damage::ExtraDrop);
        let result = if resume {
            run(store
                .reply_to(ticket(&inner))
                .unwrap()
                .resume(Ok(&[Value::I32(0)])))
            .map(|_| ())
        } else {
            store.abandon(ticket(&inner))
        };
        assert!(host.faults().next.is_none());
        assert_eq!(result, Err(Error::InvalidState));
        assert_eq!((store.spent(), store.live()), before);
        assert_eq!(
            store.snapshot(&mut Stream::default()).err(),
            Some(SnapshotError::Runtime(Error::InvalidState))
        );
        assert_eq!(run(store.begin_invoke(f, &[])), Err(Error::InvalidState));
    }
}

/// A start trap preserves the linked instance. Internal and host failures
/// must stop the store even when they arrive through a callback.
#[test]
fn callback_failure_after_linking() {
    let host = Local::default();
    let module = parse(&host, &wat(MODULE), Limits::default()).unwrap();
    let denied = willclimb::HostError::Denied;
    for (failure, error) in [
        (CallbackError::Host(denied), Error::Host(denied)),
        (CallbackError::Trap(Trap::InvalidState), Error::InvalidState),
    ] {
        let mut store = Store::new(&host, Policy::default());
        let step = run(store.begin_instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
        assert!(matches!(step, Step::Call(_)));
        // A nested link failure cannot be forwarded as a failure to link
        // the already-running start function.
        assert_eq!(
            run(store.begin_instantiate(&module, |_, _, _| None)),
            Err(Error::Unlinkable)
        );
        let trap = Trap::Unreachable;
        let balances = (store.spent(), store.live());
        assert_eq!(
            run(store
                .reply_to(ticket(&step))
                .unwrap()
                .resume(Err(CallbackError::Trap(trap)))),
            Err(Error::Trap(trap))
        );
        assert_eq!((store.spent(), store.live()), balances);
        assert_eq!(store.sources().unwrap().len(), 1);
        let instance = store.instance(0).unwrap();
        let callback = store.entry(instance, "callback").unwrap();
        let args = [Value::I32(8)];
        let call = run(store.begin_invoke(callback, &args)).unwrap();
        assert_ne!(call, step);
        assert_eq!(
            run(store.reply_to(ticket(&call)).unwrap().resume(Err(failure))),
            Err(error)
        );
        // A failed call leaves the published rows intact but the store
        // unavailable, even if the host is no longer stopped.
        assert_eq!(store.sources().err(), Some(Error::InvalidState));
        assert_eq!(
            store.snapshot(&mut Stream::default()),
            Err(SnapshotError::Runtime(Error::InvalidState))
        );
        assert_eq!(
            run(store.begin_invoke(callback, &args)),
            Err(Error::InvalidState)
        );
    }
}

/// A trap normally unwinds only the nested call. If the host instead
/// drops both frames, the caller must never resume at a different PC.
#[test]
fn destructive_trap_rollback() {
    let host = Local::default();
    let module = parse(&host, &wat(MODULE), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let outer = store.entry(i, "outer").unwrap();
    let trap = store.entry(i, "trap").unwrap();
    let call = run(store.begin_invoke(outer, &[])).unwrap();
    host.faults().next = Some(Damage::ExtraDrop);
    assert_eq!(run(store.begin_invoke(trap, &[])), Err(Error::InvalidState));
    assert!(host.faults().next.is_none());
    assert_eq!(store.values(), Err(Error::InvalidState));
    assert_eq!(store.abandon(ticket(&call)), Err(Error::InvalidState));
}

/// An abandoned call and a second store can have the same depth, host
/// key, signature and arguments. Neither can cancel or answer the replacement.
#[test]
fn reused_callback_depth() {
    let host = Local::default();
    let module = parse(&host, &wat(MODULE), Limits::default()).unwrap();
    let start = || {
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
        let outer = store.entry(i, "outer").unwrap();
        (store, outer)
    };
    let (mut store, outer) = start();
    let (mut other, foreign) = start();
    let first = run(store.begin_invoke(outer, &[])).unwrap();
    let second = run(other.begin_invoke(foreign, &[])).unwrap();
    // Cancelling the parent must also discard its reentrant child.
    let child = run(store.begin_invoke(outer, &[])).unwrap();
    store.abandon(ticket(&first)).unwrap();
    assert_eq!(store.suspension_depth(), 0);
    let current = run(store.begin_invoke(outer, &[])).unwrap();
    let before = (store.spent(), store.live());
    for stale in [&first, &second, &child] {
        assert_eq!(store.abandon(ticket(stale)), Err(Error::Argument));
        assert_eq!(store.suspension_depth(), 1);
        assert!(matches!(
            store.reply_to(ticket(stale)),
            Err(Error::Argument)
        ));
    }
    assert_eq!((store.spent(), store.live()), before);
    assert_eq!(store.values().unwrap().raw(), [Value::I32(3)]);
    for (s, step) in [(&mut store, current), (&mut other, second)] {
        let result = run(s
            .reply_to(ticket(&step))
            .unwrap()
            .resume(Ok(&[Value::I32(40)])));
        assert_eq!(result, Ok(Step::Return));
        assert_eq!(s.values().unwrap().raw(), [Value::I32(42)]);
    }
}

/// A short view of the suspension stack cannot make a callback look idle.
#[test]
fn pending_depth() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/pending_depth.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let step = run(store.begin_instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    run(store
        .reply_to(ticket(&step))
        .unwrap()
        .resume(Ok(&[Value::I32(1)])))
    .unwrap();
    let step = run(store.begin_instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let live = store.live();
    let spent = store.spent();
    host.faults().shift_on_length = Some(1);
    let depth = store.suspension_depth();
    let mut stream = Stream::default();
    let snapshot = store.snapshot(&mut stream);
    let pending = store.pending_call();
    host.faults().shift_on_length = None;
    assert_eq!(snapshot, Err(Error::InvalidState.into()));
    assert_eq!(depth, 1);
    assert_eq!(pending, Err(Error::InvalidState));
    assert!(stream.0.is_empty());
    assert_eq!(store.live(), live);
    assert_eq!(store.spent(), spent);
    let Step::Instance(i) = run(store
        .reply_to(ticket(&step))
        .unwrap()
        .resume(Ok(&[Value::I32(99)])))
    .unwrap() else {
        panic!("start did not finish")
    };
    assert_eq!(
        store.global(store.global_entry(i, "g").unwrap()),
        Ok(Value::I32(99))
    );
}

/// A shortened direct destination must fail before the host call can have effects.
#[test]
fn direct_destination_arity() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/direct_destination_arity.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let f = store.entry(i, "f").unwrap();
    // The replacement and both results fit; hide the last slot on the
    // direct call's writable borrow. Key 1 answers only one result.
    host.faults().short_read = Some((3, 3));
    let got = run(store.invoke(f, &[Value::I32(9)]));
    assert_eq!(host.faults().short_read, None);
    assert_eq!(got, Err(Error::InvalidState));
    assert_eq!(host.calls.load(SeqCst), 0);
}

/// A different host view cannot change the issued arity of a callback or its return.
#[test]
fn borrowed_step_arity() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/borrowed_step_arity.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut s = Store::new(&host, Policy::default());
    let i = run(s.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let f = s.entry(i, "call").unwrap();
    let args = [Value::I32(7), Value::I32(12)];
    let step = run(s.begin_invoke(f, &[])).unwrap();
    let short = |s: &Store<'_, Local>| {
        let counts = (s.spent(), s.live());
        host.faults().shift_on_length = Some(args.len());
        let got = s.values().map(|v| v.iter().collect::<Vec<_>>());
        host.faults().shift_on_length = None;
        assert_eq!((s.spent(), s.live()), counts);
        assert!(s.values().unwrap().iter().eq(args));
        got
    };
    let pending = short(&s);
    assert!(matches!(
        run(s.reply_to(ticket(&step)).unwrap().resume(Ok(&args[..1]))),
        Ok(Step::Return)
    ));
    let returned = short(&s);
    assert_eq!(
        [pending, returned],
        [Err(Error::InvalidState), Err(Error::InvalidState)]
    );
}

/// A short host view cannot end the guest frame before its next instruction.
#[test]
fn hidden_activation() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/hidden_activation.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |s, _, _| s.grant_host(6))).unwrap();
    let entry = store.entry(instance, "run").unwrap();
    let result = run(store.invoke(entry, &[]));
    host.faults().shift_on_length = None;
    assert_eq!(result, Err(Error::InvalidState));
    assert_eq!(run(store.invoke(entry, &[])), Err(Error::InvalidState));
}

/// A short host view cannot redirect a block exit to the function return.
#[test]
fn hidden_label() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/hidden_label.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |s, _, _| s.grant_host(7))).unwrap();
    let entry = store.entry(instance, "run").unwrap();
    let result = run(store.invoke(entry, &[]));
    host.faults().shift_on_length = None;
    assert_eq!(result, Err(Error::InvalidState));
    assert_eq!(run(store.invoke(entry, &[])), Err(Error::InvalidState));
}

/// A resolver may forward a guest exception only to the store that issued it.
#[test]
fn forwarded_link_exception() {
    let host = Local::default();
    let provider = parse(&host, &wat(MODULE), Limits::default()).unwrap();
    let bytes = wat(include_str!("cases/exchanged_callbacks.wat"));
    let consumer = parse(&host, &bytes, Limits::default()).unwrap();
    let throwing_store = || {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&provider, |s, _, _| s.grant_host(1))).unwrap();
        let entry = store.entry(instance, "throw").unwrap();
        let error = run(store.begin_invoke(entry, &[])).unwrap_err();
        assert!(matches!(error, Error::Exception(_)));
        (store, error)
    };
    let (_, foreign) = throwing_store();
    let (mut store, local) = throwing_store();
    for (error, expected) in [(local, local), (foreign, Error::Argument)] {
        let result = run(store.instantiate(&consumer, |s, _, name| match name {
            "a" => s.grant_host(1),
            _ => Some(Err(error)),
        }));
        assert_eq!(result, Err(expected));
    }
    let retry = run(store.instantiate(&consumer, |s, _, _| s.grant_host(1))).unwrap();
    assert_eq!(store.instance(1), Ok(retry));
}

/// Even an authentic callback reply must not throw another store's exception.
#[test]
fn foreign_exception_leaves_the_callback_pending() {
    let bytes = wat(include_str!(
        "cases/foreign_exception_leaves_the_callback_pending.wat"
    ));
    let host = Local::default();
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let new = |payload| {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
        let tag = store.tag_entry(instance, "tag").unwrap();
        let caught = store.entry(instance, "catch").unwrap();
        let ex = run(store.exception(tag, &[Value::I32(payload)])).unwrap();
        (store, caught, ex)
    };
    let (_, _, foreign) = new(17);
    let (mut store, caught, own) = new(42);
    assert_eq!(own.id(), foreign.id());
    let call = run(store.begin_invoke(caught, &[])).unwrap();
    let balance = (store.live(), store.spent());
    let result = run(store
        .reply_to(ticket(&call))
        .unwrap()
        .resume(Err(CallbackError::Exception(foreign))));
    assert_eq!(
        result,
        Err(Error::Argument),
        "visible values {:?}",
        store.values()
    );
    assert_eq!(store.exception_payload(foreign), Err(Error::Argument));
    assert_eq!(balance, (store.live(), store.spent()));
    let retry = store.reply_to(ticket(&call)).unwrap();
    assert_eq!(
        run(retry.resume(Err(CallbackError::Exception(own)))),
        Ok(Step::Return)
    );
    assert_eq!(store.values().unwrap().raw(), [Value::I32(42)]);
}

/// Callback replies never offer live results to a host append operation.
#[test]
fn callback_reply_preserves_result_order() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "cases/callback_reply_preserves_result_order.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let diff = store.entry(i, "diff").unwrap();
    // Only the first reply appends a pair of vacant slots. Reuse appends none.
    for (reorder, remaining) in [
        (true, None),
        (true, Some(Damage::ReversePair)),
        (false, None),
    ] {
        let call = run(store.begin_invoke(diff, &[])).unwrap();
        host.faults().next = reorder.then_some(Damage::ReversePair);
        let reply = store.reply_to(ticket(&call)).unwrap();
        assert_eq!(
            run(reply.resume(Ok(&[Value::I32(11), Value::I32(4)]))),
            Ok(Step::Return)
        );
        assert_eq!(host.faults().next.take(), remaining);
        assert_eq!(store.values().unwrap().raw(), [Value::I32(7)]);
    }
}

/// An exported tag from another store must not name this module's private handler.
#[test]
fn foreign_tag_cannot_issue_local_exception() {
    let public = wat(include_str!(
        "cases/foreign_tag_cannot_issue_local_exception.wat"
    ));
    let private = wat(include_str!(
        "cases/foreign_tag_cannot_issue_local_exception_2.wat"
    ));
    let host = Local::default();
    let public = parse(&host, &public, Limits::default()).unwrap();
    let private = parse(&host, &private, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let id = run(store.instantiate(&public, |_, _, _| None)).unwrap();
    let tag = store.tag_entry(id, "tag").unwrap();

    let mut other = Store::new(&host, Policy::default());
    let id = run(other.instantiate(&private, |s, _, _| s.grant_host(1))).unwrap();
    assert_eq!(
        other.tag_entry(id, "tag"),
        Err(willclimb::ExportError::Missing)
    );
    let f = other.entry(id, "catch").unwrap();
    let pending = run(other.begin_invoke(f, &[])).unwrap();
    let before = (other.spent(), other.live());
    assert_eq!(
        run(other.exception(tag, &[Value::I32(73)])),
        Err(Error::Argument)
    );
    assert_eq!(before, (other.spent(), other.live()));
    let reply = other.reply_to(ticket(&pending)).unwrap();
    assert_eq!(run(reply.resume(Ok(&[]))), Ok(Step::Return));
    assert_eq!(other.values().unwrap().raw(), [Value::I32(42)]);
}

/// Equal indices confer no rights to another store's private globals and tables.
#[test]
fn foreign_externs() {
    let host = Local::default();
    let source = wat(include_str!("cases/foreign_externs.wat"));
    let private = wat(include_str!("cases/foreign_externs_2.wat"));
    let a = parse(&host, &source, Limits::default()).unwrap();
    let b = parse(&host, &private, Limits::default()).unwrap();
    let mut first = Store::new(&host, Policy::default());
    let mut second = Store::new(&host, Policy::default());
    let a = run(first.instantiate(&a, |_, _, _| None)).unwrap();
    let b = run(second.instantiate(&b, |_, _, _| None)).unwrap();
    let g = first.global_entry(a, "g").unwrap();
    let t = first.table_entry(a, "t").unwrap();
    let resources = (second.spent(), second.live());
    let value = Value::Ref(willclimb::HostRef::external(42));
    assert_eq!(second.global(g), Err(Error::Argument));
    assert_eq!(second.table_get(t, 0), Err(Error::Argument));
    assert_eq!(
        run(second.global_set(g, Value::I32(42))),
        Err(Error::Argument)
    );
    assert_eq!(run(second.table_set(t, 0, value)), Err(Error::Argument));
    assert_eq!(run(second.table_grow(t, 1, value)), Err(Error::Argument));
    assert_eq!((second.spent(), second.live()), resources);
    let peek = second.entry(b, "peek").unwrap();
    assert_eq!(
        run(second.invoke(peek, &[])).unwrap().raw(),
        [Value::I32(2), Value::I32(1), Value::I32(1)]
    );
}

/// Exchanging two suspended callbacks cannot redirect the next reentry.
#[test]
fn exchanged_callbacks() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/exchanged_callbacks.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    for prefix in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
        let a = store.entry(i, "a").unwrap();
        let b = store.entry(i, "b").unwrap();
        let _first = run(store.begin_invoke(a, &[])).unwrap();
        if prefix {
            // A correct newest row cannot vouch for a displaced caller.
            let _second = run(store.begin_invoke(b, &[])).unwrap();
            host.faults().next = Some(Damage::SwapPrefix);
            let inner = run(store.begin_invoke(a, &[])).unwrap();
            assert!(host.faults().next.is_none());
            assert_eq!(store.abandon(ticket(&inner)), Err(Error::InvalidState));
        } else {
            // Publication must agree with the function selected by the step.
            host.faults().next = Some(Damage::ReversePair);
            let nested = run(store.begin_invoke(b, &[]));
            assert!(host.faults().next.is_none());
            assert_eq!(nested, Err(Error::InvalidState));
        }
        assert_eq!(store.pending_call(), Err(Error::InvalidState));
        assert_eq!(run(store.begin_invoke(a, &[])), Err(Error::InvalidState));
    }
}

/// A removed callback cannot return over a later occupant of the same slot.
#[test]
fn expired_caller() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/exchanged_callbacks.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    for reply in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
        let a = store.entry(i, "a").unwrap();
        let b = store.entry(i, "b").unwrap();
        let _first = run(store.begin_invoke(a, &[])).unwrap();
        let _second = run(store.begin_invoke(a, &[])).unwrap();
        let retired = run(store.begin_invoke(a, &[])).unwrap();
        host.faults().stale_third = true;
        host.faults().late_replay = true;
        if reply {
            assert_eq!(
                run(store.reply_to(ticket(&retired)).unwrap().resume(Ok(&[]))),
                Ok(Step::Return)
            );
        } else {
            store.abandon(ticket(&retired)).unwrap();
        }
        assert!(!host.faults().stale_third);
        let _replacement = run(store.begin_invoke(b, &[])).unwrap();
        let nested = run(store.begin_invoke(a, &[])).unwrap();
        assert!(!host.faults().late_replay);
        let result = run(store.reply_to(ticket(&nested)).unwrap().resume(Ok(&[])));
        assert_eq!(result, Err(Error::InvalidState));
        assert_eq!(
            store.reply_to(ticket(&retired)).err(),
            Some(Error::InvalidState)
        );
    }
}

/// A bare function index in a different store can name a private function.
#[test]
fn forward_function_between_stores() {
    let host = Local::default();
    let source = |n| {
        format!(
            include_str!("cases/forward_function_between_stores.wat.in"),
            n = n
        )
    };
    let a = parse(&host, &wat(&source(17)), Limits::default()).unwrap();
    let b = parse(&host, &wat(&source(99)), Limits::default()).unwrap();
    let global = parse(
        &host,
        &wat(include_str!("cases/forward_function_between_stores.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut left = Store::new(&host, Policy::default());
    let mut right = Store::new(&host, Policy::default());
    let x = run(left.instantiate(&a, |_, _, _| None)).unwrap();
    let y = run(right.instantiate(&b, |_, _, _| None)).unwrap();
    let make = left.entry(x, "make").unwrap();
    let apply = right.entry(y, "apply").unwrap();
    let xt = left.table_entry(x, "t").unwrap();
    let yt = right.table_entry(y, "t").unwrap();
    let slot = left.table_get(xt, 0).unwrap();
    let target = right.global_entry(y, "slot").unwrap();
    let tag = right.tag_entry(y, "event").unwrap();
    let before = (right.spent(), right.live());
    assert_eq!(run(right.table_set(yt, 0, slot)), Err(Error::Argument));
    assert_eq!(run(right.table_grow(yt, 1, slot)), Err(Error::Argument));
    assert_eq!(run(right.global_set(target, slot)), Err(Error::Argument));
    assert_eq!(
        run(right.check_operand(Operand::TableElement(yt), slot)),
        Err(Error::Argument)
    );
    assert_eq!(run(right.exception(tag, &[slot])), Err(Error::Argument));
    assert_eq!(run(right.new_global(&global, slot)), Err(Error::Argument));
    assert_eq!(right.global(target), Ok(Value::Ref(HostRef::NULL)));

    let reference = run(left.invoke(make, &[])).unwrap().get(0).unwrap();
    assert_eq!(slot, reference);
    let other = right.table_get(yt, 0).unwrap();
    assert_ne!(reference, other);
    assert_eq!(
        reference.reference().unwrap().raw(),
        other.reference().unwrap().raw()
    );
    assert_eq!(run(right.invoke(apply, &[reference])), Err(Error::Argument));
    assert_eq!(
        run(right.begin_invoke(apply, &[reference])),
        Err(Error::Argument)
    );
    assert_eq!(before, (right.spent(), right.live()));
    let local = [
        Operand::Parameter(apply, 0),
        Operand::Payload(tag, 0),
        Operand::TableElement(yt),
    ];
    for operand in local {
        assert_eq!(run(left.check_operand(operand, slot)), Err(Error::Argument));
        run(right.check_operand(operand, other)).unwrap();
    }
    run(right.global_set(target, other)).unwrap();
    assert_eq!(right.global(target), Ok(other));
    let saved = run(right.new_global(&global, other)).unwrap();
    assert_eq!(right.global(saved), Ok(other));
    let event = run(right.exception(tag, &[other])).unwrap();
    assert_eq!(
        right.exception_payload(event).unwrap().1.get(0),
        Some(other)
    );
    assert_eq!(
        run(right.invoke(apply, &[other])).unwrap().raw(),
        [Value::I32(99)]
    );
    let original = left.entry(x, "apply").unwrap();
    run(left.table_set(xt, 0, reference)).unwrap();
    assert_eq!(
        run(left.invoke(original, &[reference])).unwrap().raw(),
        [Value::I32(17)]
    );
}

/// A foreign result must not consume the suspended entry. A retry with
/// the original store's private function still reaches the original code.
#[test]
fn retry_foreign_result() {
    let host = Local::default();
    let source = |n| format!(include_str!("cases/retry_foreign_result.wat.in"), n = n);
    let a = parse(&host, &wat(&source(17)), Limits::default()).unwrap();
    let b = parse(&host, &wat(&source(99)), Limits::default()).unwrap();
    let mut left = Store::new(&host, Policy::default());
    let mut right = Store::new(&host, Policy::default());
    let x = run(left.instantiate(&a, |s, _, _| s.grant_host(1))).unwrap();
    let y = run(right.instantiate(&b, |s, _, _| s.grant_host(1))).unwrap();
    let first = run(left.begin_invoke(left.entry(x, "run").unwrap(), &[])).unwrap();
    let next = run(right.begin_invoke(right.entry(y, "run").unwrap(), &[])).unwrap();
    let own = left.values().unwrap().get(0).unwrap();
    let other = right.values().unwrap().get(0).unwrap();
    let before = (left.spent(), left.live());
    assert_eq!(
        run(left.reply_to(ticket(&first)).unwrap().resume(Ok(&[other]))),
        Err(Error::Argument)
    );
    assert_eq!(before, (left.spent(), left.live()));
    assert_eq!(left.suspension_depth(), 1);
    assert_eq!(left.values().unwrap().get(0), Some(own));
    assert_eq!(
        run(left.reply_to(ticket(&first)).unwrap().resume(Ok(&[own]))),
        Ok(Step::Return)
    );
    assert_eq!(left.values().unwrap().raw(), [Value::I32(17)]);
    right.abandon(ticket(&next)).unwrap();

    // A direct reply that echoes the last argument is only valid in the
    // original store, even for calls through the very same host.
    let a = left.entry(x, "run").unwrap();
    let b = right.entry(y, "run").unwrap();
    assert_eq!(run(left.invoke(a, &[])).unwrap().raw(), [Value::I32(17)]);
    assert_eq!(run(right.invoke(b, &[])).unwrap_err(), Error::Argument);
    assert_eq!(run(right.invoke(b, &[])).unwrap().raw(), [Value::I32(99)]);
}

/// Portable host identities and i31 references do not select any store row.
#[test]
fn transfer_immediate_references() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/transfer_immediate_references.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut left = Store::new(&host, Policy::default());
    let mut right = Store::new(&host, Policy::default());
    let x = run(left.instantiate(&module, |_, _, _| None)).unwrap();
    let y = run(right.instantiate(&module, |_, _, _| None)).unwrap();
    let small = HostRef::i31(I31::from_i32(-5));
    assert_eq!(small.reference().as_eq(), Some(small));
    let input = [
        HostRef::external(7),
        HostRef::host(7),
        small.reference(),
        HostRef::NULL,
    ]
    .map(Value::Ref);
    let args = run(left.invoke(left.entry(x, "echo").unwrap(), &input))
        .unwrap()
        .iter()
        .collect::<Vec<_>>();
    assert_eq!(args, input);
    let out = run(right.invoke(right.entry(y, "echo").unwrap(), &args)).unwrap();
    assert!(out.iter().eq(input));
}

/// An external table conversion must use the declared destination, not an
/// unrelated table reached through the same store-relative number.
#[test]
fn foreign_conversion_target() {
    let host = Local::default();
    let a = parse(
        &host,
        &wat(include_str!("cases/foreign_conversion_target.wat")),
        Limits::default(),
    )
    .unwrap();
    let b = parse(
        &host,
        &wat(include_str!("cases/foreign_conversion_target_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut left = Store::new(&host, Policy::default());
    let mut right = Store::new(&host, Policy::default());
    let x = run(left.instantiate(&a, |_, _, _| None)).unwrap();
    let y = run(right.instantiate(&b, |_, _, _| None)).unwrap();
    let xt = left.table_entry(x, "t").unwrap();
    let yt = right.table_entry(y, "t").unwrap();
    let target = Operand::TableElement(xt);
    let value = Value::Ref(HostRef::external(1));
    assert_eq!(xt.address(), yt.address());
    assert_eq!(run(left.check_operand(target, value)), Err(Error::Argument));
    let before = right.spent();
    assert_eq!(
        run(right.check_operand(target, value)),
        Err(Error::Argument)
    );
    assert_eq!(right.spent(), before);
    run(right.check_operand(Operand::TableElement(yt), value)).unwrap();
}

/// A delayed conversion must not advance the next callback at the same depth.
#[test]
fn stale_conversion_target() {
    let host = Local::default();
    let m = parse(
        &host,
        &wat(include_str!("cases/stale_conversion_target.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&m, |s, _, _| s.grant_host(1))).unwrap();
    let cb = store.entry(i, "cb").unwrap();
    let old = run(store.begin_invoke(cb, &[])).unwrap();
    let target = Operand::CallbackResult(ticket(&old), 0);
    store.abandon(ticket(&old)).unwrap();
    let fresh = run(store.begin_invoke(cb, &[])).unwrap();
    let before = store.spent();
    let arg = Value::I32(73);
    assert_eq!(run(store.check_operand(target, arg)), Err(Error::Argument));
    assert_eq!(store.spent(), before);
    run(store.check_operand(Operand::CallbackResult(ticket(&fresh), 0), arg)).unwrap();
    assert_eq!(
        run(store.reply_to(ticket(&fresh)).unwrap().resume(Ok(&[arg]))),
        Ok(Step::Return)
    );
    assert_eq!(store.values().unwrap().get(0), Some(arg));
}

/// A malformed notification reply must not lose its wake count or ticket.
#[test]
fn retry_notification() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/retry_notification.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let entry = store.entry(i, "notify").unwrap();
    let Step::Notify(first) = run(store.begin_invoke(entry, &[Value::I32(2)])).unwrap() else {
        panic!("expected notification")
    };
    let suspension = first.suspension();
    let wake = store.notification(&first).unwrap();
    assert_eq!((wake.memory, wake.address, wake.count), (0, 0, 2));
    // Wake counts are unsigned even when the Wasm i32 sign bit is set.
    let Step::Notify(nested) = run(store.begin_invoke(entry, &[Value::I32(-1)])).unwrap() else {
        panic!("expected notification")
    };
    assert_eq!(store.notification(&first), Err(Error::Argument));
    assert_eq!(store.notification(&nested).unwrap().count, u32::MAX);
    assert_eq!(
        run(store
            .reply_to(nested.suspension())
            .unwrap()
            .resume(Ok(&[Value::I32(-1)]))),
        Ok(Step::Return)
    );
    assert_eq!(store.notification(&nested), Err(Error::Argument));
    assert_eq!(store.notification(&first).unwrap().count, 2);
    assert_eq!(store.values().unwrap().raw(), [Value::I32(-1)]);
    let before = (store.spent(), store.live());
    assert_eq!(
        run(store.reply_to(suspension).unwrap().resume(Ok(&[]))),
        Err(Error::Argument)
    );
    for invalid in [Value::I32(3), Value::I32(-1), Value::I64(1)] {
        assert_eq!(
            run(store.reply_to(suspension).unwrap().resume(Ok(&[invalid]))),
            Err(Error::Argument)
        );
        assert_eq!(store.suspension_depth(), 1);
        assert_eq!(store.notification(&first).unwrap().count, 2);
        assert_eq!(store.values().unwrap().raw(), [Value::I32(-1)]);
    }
    assert_eq!((store.spent(), store.live()), before);
    assert_eq!(
        run(store
            .reply_to(suspension)
            .unwrap()
            .resume(Ok(&[Value::I32(1)]))),
        Ok(Step::Return)
    );
    assert_eq!(store.values().unwrap().raw(), [Value::I32(1)]);
    let Step::Notify(last) = run(store.begin_invoke(entry, &[Value::I32(2)])).unwrap() else {
        panic!("expected notification")
    };
    assert_eq!(store.notification(&first), Err(Error::Argument));
    store.abandon(last.suspension()).unwrap();
    assert_eq!(store.notification(&last), Err(Error::Argument));
}

/// Writing a reply into spare capacity must not exchange the caller's operands.
#[test]
fn moved_operand_under_reply() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/moved_operand_under_reply.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let call = store.entry(i, "call").unwrap();
    let step = run(store.begin_invoke(call, &[])).unwrap();
    let reply = store.reply_to(ticket(&step)).unwrap();
    host.faults().next = Some(Damage::SwapFirst);
    let result = run(reply.resume(Ok(&[Value::I32(0)])));
    assert_eq!(host.faults().next, None);
    assert_eq!(
        result.and_then(|_| store.values().map(|v| v.get(0))),
        Err(Error::InvalidState)
    );
    assert_eq!(store.values(), Err(Error::InvalidState));
}

/// A retired label cannot redirect a later branch at the same stack depth.
#[test]
fn retired_label_cannot_repeat_effects() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "cases/retired_label_cannot_repeat_effects.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let once = store.entry(i, "once").unwrap();
    run(store.invoke(once, &[])).unwrap();
    assert_eq!(store.values().unwrap().raw(), [Value::I32(1)]);
    host.faults().stale_third = true;
    let replay = run(store.invoke(once, &[]));
    assert!(!host.faults().stale_third);
    assert_eq!(replay.map(willclimb::Values::raw), Err(Error::InvalidState));
}

/// Reusing the same frame depth, instance and operand base must not execute
/// the unreachable suffix after an earlier function's return.
#[test]
fn retired_frame_cannot_execute_unreachable_code() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "cases/retired_frame_cannot_execute_unreachable_code.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let entry = store.entry(i, "run").unwrap();
    assert_eq!(
        run(store.invoke(entry, &[])).unwrap().raw(),
        [Value::I32(7)]
    );
    host.faults().stale_third = true;
    let replay = run(store.invoke(entry, &[]));
    assert!(!host.faults().stale_third);
    assert_eq!(replay.map(willclimb::Values::raw), Err(Error::InvalidState));
}

/// Identical offsets in two stores need not describe the same declarations.
#[test]
fn metadata_requires_issuer() {
    let host = Local::default();
    let make = |param: &str| {
        parse(
            &host,
            &wat(&format!(
                include_str!("cases/metadata_requires_issuer.wat.in"),
                param = param
            )),
            Limits::default(),
        )
        .unwrap()
    };
    let left = make("i32");
    let right = make("i64");
    let mut a = Store::new(&host, Policy::default());
    let mut b = Store::new(&host, Policy::default());
    let ia = run(a.instantiate(&left, |_, _, _| None)).unwrap();
    let ib = run(b.instantiate(&right, |_, _, _| None)).unwrap();
    let f = a.entry(ia, "f").unwrap();
    let sig = SignatureEntry::Func(f);
    assert_eq!(a.signature(sig).unwrap().0, [ValType::I32]);
    let other = SignatureEntry::Func(b.entry(ib, "f").unwrap());
    assert_eq!(b.signature(other).unwrap().0, [ValType::I64]);
    assert_eq!(a.export(ia, "f"), b.export(ib, "f"));
    let before = (b.spent(), b.live());
    assert_eq!(b.function_index(f), Err(Error::Argument));
    for source in [sig, SignatureEntry::Tag(a.tag_entry(ia, "e").unwrap())] {
        assert_eq!(a.signature(source).unwrap().0, [ValType::I32]);
        assert_eq!(b.signature(source), Err(Error::Argument));
    }
    for source in [
        TypeEntry::Signature(sig),
        TypeEntry::Global(a.global_entry(ia, "g").unwrap()),
        TypeEntry::Table(a.table_entry(ia, "t").unwrap()),
    ] {
        assert_eq!(
            a.owner(source).unwrap().bytes,
            left.metadata().unwrap().view().bytes
        );
        assert!(matches!(b.owner(source), Err(Error::Argument)));
    }
    assert_eq!((b.spent(), b.live()), before);
}

/// A dropped admission has not displaced the active call or its arguments.
#[test]
fn parked_nested_admission_preserves_reply() {
    use std::{
        pin::pin,
        task::{Context, Waker},
    };

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "cases/parked_nested_admission_preserves_reply.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let suspend = |policy| {
        let mut store = Store::new(&host, policy);
        let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
        let f = store.entry(i, "f").unwrap();
        let call = run(store.begin_invoke(f, &[Value::I32(3)])).unwrap();
        let nested = store.entry(i, "nested").unwrap();
        let target = store.entry(i, "target").unwrap().value();
        (store, nested, target, f, call)
    };
    let spent = suspend(Policy::default()).0.spent();
    // Stop at entry, the subtype walk, and copying a suspended import's
    // operands for reentry through the scalar signature.
    for (fuel, scalar) in [(spent, false), (spent + 2, false), (spent + 2, true)] {
        let mut policy = Policy::default();
        policy.set(willclimb::Resource::Fuel, willclimb::Limit::Finite(fuel));
        let (mut store, nested, target, f, call) = suspend(policy);
        let live = store.live();
        let mut cx = Context::from_waker(Waker::noop());
        {
            let (entry, arg) = if scalar {
                (f, Value::I32(9))
            } else {
                (nested, target)
            };
            let args = [arg];
            let mut entry = pin!(store.begin_invoke(entry, &args));
            assert!(entry.as_mut().poll(&mut cx).is_pending());
        }
        assert!(host.pump.request().is_none());
        assert_eq!((store.spent(), store.live()), (fuel, live));
        assert_eq!(store.argument(import(&call), 0), Ok(Value::I32(3)));
        {
            let reply = store.reply_to(ticket(&call)).unwrap();
            let mut resume = pin!(reply.resume(Ok(&[Value::I32(7)])));
            let result = match resume.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(result) => result,
                std::task::Poll::Pending => {
                    host.pump.request().unwrap().grant_maximum().unwrap();
                    run(resume)
                }
            };
            assert_eq!(result, Ok(Step::Return));
        }
        assert_eq!(store.value(0), Ok(Value::I32(7)));
        store.snapshot(&mut Stream::default()).unwrap();
    }
}

/// A parked result reservation keeps the callback arguments and ticket retryable.
#[test]
fn dropped_reply_reservation() {
    dropped_reply("wide");
    dropped_reply("caller");
}

fn dropped_reply(name: &str) {
    use std::pin::pin;
    use std::task::{Context, Waker};
    use willclimb::{Limit, Resource};

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/dropped_reply.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut baseline = Store::new(&host, Policy::default());
    let id = run(baseline.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let entry = baseline.entry(id, name).unwrap();
    let pending = run(baseline.begin_invoke(entry, &[Value::I32(17)])).unwrap();
    let live = baseline.live();
    let results = [Value::I32(42); 8];
    assert_eq!(
        run(baseline
            .reply_to(ticket(&pending))
            .unwrap()
            .resume(Ok(&results))),
        Ok(Step::Return)
    );

    let mut policy = Policy::default();
    policy.set(Resource::MemoryBytes, Limit::Finite(live));
    let mut store = Store::new(&host, policy);
    let id = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let entry = store.entry(id, name).unwrap();
    let pending = run(store.begin_invoke(entry, &[Value::I32(17)])).unwrap();
    let mut cx = Context::from_waker(Waker::noop());
    let spent = store.spent();
    {
        let mut waiting = pin!(
            store
                .reply_to(ticket(&pending))
                .unwrap()
                .resume(Ok(&results))
        );
        assert!(waiting.as_mut().poll(&mut cx).is_pending());
    }
    // Cancellation during the same reservation preserves the funded
    // operands, suspended ticket and visible arguments for another attempt.
    {
        let mut waiting = pin!(
            store
                .reply_to(ticket(&pending))
                .unwrap()
                .resume(Ok(&results))
        );
        assert!(waiting.as_mut().poll(&mut cx).is_pending());
        host.cancelled.store(true, SeqCst);
        assert_eq!(
            waiting.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Err(Error::Cancelled))
        );
        host.cancelled.store(false, SeqCst);
    }
    let interrupted = store.spent() - spent;
    // Each attempt pays for one initialized operand or retained guest local.
    assert_eq!(interrupted, 2);
    assert_eq!(store.live(), live);
    assert_eq!(store.suspension_depth(), 1);
    assert_eq!(
        store.arguments(import(&pending)).unwrap().raw(),
        [Value::I32(17)]
    );
    {
        let mut retry = pin!(
            store
                .reply_to(ticket(&pending))
                .unwrap()
                .resume(Ok(&results))
        );
        assert!(retry.as_mut().poll(&mut cx).is_pending());
        host.pump.request().unwrap().grant_maximum().unwrap();
        assert_eq!(run(retry), Ok(Step::Return));
    }
    assert_eq!(store.values().unwrap().raw(), [Value::I32(42); 8]);
    assert_eq!(store.live(), baseline.live());
    assert_eq!(store.spent(), baseline.spent() + interrupted);
    store.snapshot(&mut Stream::default()).unwrap();
}

/// A retiring allocation can unwind after replacing a call's operands.
/// The damaged ticket can only be abandoned. Its caller remains resumable.
#[cfg(panic = "unwind")]
#[test]
fn interrupted_reply() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/interrupted_reply.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let id = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let entry = store.entry(id, "reply").unwrap();
    let outer = run(store.begin_invoke(entry, &[Value::I32(9)])).unwrap();
    let inner = run(store.begin_invoke(entry, &[Value::I32(17)])).unwrap();
    let results = [Value::I32(42); 8];
    let live = store.live();
    host.tracking.interrupt_next_drop();
    let failure = catch_unwind(AssertUnwindSafe(|| {
        run(store.reply_to(ticket(&inner)).unwrap().resume(Ok(&results)))
    }));
    failure.unwrap_err();
    assert!(store.live() > live);
    let spent = store.spent();
    assert_eq!(store.pending_call(), Err(Error::InvalidState));
    assert!(matches!(
        store.reply_to(ticket(&inner)),
        Err(Error::InvalidState)
    ));
    store.abandon(ticket(&inner)).unwrap();
    assert_eq!(
        store.arguments(import(&outer)).unwrap().raw(),
        [Value::I32(9)]
    );
    assert_eq!(store.spent(), spent);
    assert_eq!(
        run(store.reply_to(ticket(&outer)).unwrap().resume(Ok(&results))),
        Ok(Step::Return)
    );
    assert_eq!(store.values().unwrap().raw(), [Value::I32(42); 8]);
    store.snapshot(&mut Stream::default()).unwrap();
}

/// Neither instance nor address storage may issue an export past a stop,
/// even if the next readable loan would clear it.
#[test]
fn export_stop() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/export_stop.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let expected = store.export(i, "f").unwrap();
    host.faults().resume_read = Some(std::sync::Arc::clone(&host.cancelled));
    let stop = |extent| {
        host.faults().cancel_read = Some((extent, 0, std::sync::Arc::clone(&host.cancelled)));
    };
    let before = (store.spent(), store.live());
    stop(1);
    assert_eq!(store.instance(i.index()), Err(Error::Cancelled));
    assert!(host.cancelled.swap(false, SeqCst));
    for extent in [1, 2] {
        stop(extent);
        assert_eq!(store.export_at(i, 0), Err(Error::Cancelled));
        // A second attempt cannot reopen storage while the host is stopped.
        assert!(matches!(store.grant_host(0), Some(Err(Error::Cancelled))));
        assert_eq!(store.export_at(i, 0), Err(Error::Cancelled));
        assert!(host.cancelled.swap(false, SeqCst));
        stop(extent);
        assert_eq!(
            store.entry(i, "f"),
            Err(willclimb::ExportError::Runtime(Error::Cancelled))
        );
        assert!(host.cancelled.swap(false, SeqCst));
        host.faults().short_once = Some(extent);
        assert_eq!(store.export_at(i, 0), Err(Error::InvalidState));
        stop(extent);
        assert!(matches!(
            store.grant_export(i, "f"),
            Some(Err(Error::Cancelled))
        ));
        assert!(host.cancelled.swap(false, SeqCst));
        host.faults().short_once = Some(extent);
        assert!(matches!(
            store.grant_export(i, "f"),
            Some(Err(Error::InvalidState))
        ));
        assert!(matches!(store.grant_export(i, "f"), Some(Ok(_))));
        assert_eq!(store.export_at(i, 0), Ok(expected));
        assert_eq!(store.export(i, "f"), Ok(expected));
    }
    assert_eq!(
        store.entry(i, "absent"),
        Err(willclimb::ExportError::Missing)
    );
    assert_eq!(
        store.export(i, "absent"),
        Err(willclimb::ExportError::Missing)
    );
    assert_eq!(
        store.memory_entry(i, "f"),
        Err(willclimb::ExportError::WrongKind)
    );
    stop(1);
    assert_eq!(
        store.export(i, "f"),
        Err(willclimb::ExportError::Runtime(Error::Cancelled))
    );
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(
        Error::from(willclimb::ExportError::Missing),
        Error::Argument
    );
    assert_eq!(
        Error::from(willclimb::ExportError::WrongKind),
        Error::Argument
    );
    assert_eq!(
        Error::from(willclimb::ExportError::Runtime(Error::Cancelled)),
        Error::Cancelled
    );
    assert_eq!(store.export_at(i, 1), Err(Error::Argument));
    assert_eq!((store.spent(), store.live()), before);
}

/// Only an absent name can select a cached fallback during linking.
#[test]
fn cancelled_import_is_present() {
    let host = Local::default();
    let provider = parse(
        &host,
        &wat(include_str!("cases/export_stop.wat")),
        Limits::default(),
    )
    .unwrap();
    let consumer = parse(
        &host,
        &wat(include_str!("cases/optional_import.wat")),
        Limits::default(),
    )
    .unwrap();
    for stop in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&provider, |_, _, _| None)).unwrap();
        let fallback = store.grant_export(instance, "f");
        let mut selected = false;
        let linked = run(store.instantiate(&consumer, |store, _, name| {
            host.cancelled.store(stop, SeqCst);
            let candidate = store.grant_export(instance, if stop { name } else { "absent" });
            host.cancelled.store(false, SeqCst);
            candidate.or_else(|| {
                selected = true;
                fallback
            })
        }));
        if stop {
            assert_eq!(linked, Err(Error::Cancelled));
            assert!(!selected);
        } else {
            linked.unwrap();
            assert!(selected);
        }
    }
}

/// The frame and label borrows must each observe cancellation before
/// another host read can resume the payer and retire the pending call.
#[test]
fn cancelled_reply_controls_preserve_ticket_and_arguments() {
    use std::sync::Arc;

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "cases/cancelled_reply_controls_preserve_ticket_and_arguments.raw.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let entry = store.entry(instance, "entry").unwrap();
    let global = store.global_entry(instance, "g").unwrap();
    let tag = store.tag_entry(instance, "tag").unwrap();
    let exception = run(store.exception(tag, &[Value::I32(99)])).unwrap();
    let pending = run(store.begin_invoke(entry, &[])).unwrap();
    let before = (store.spent(), store.live());
    for (rows, throws) in [(9, false), (4, false), (9, true), (4, true)] {
        let reply = store.reply_to(ticket(&pending)).unwrap();
        host.faults().cancel_read = Some((rows, 0, Arc::clone(&host.cancelled)));
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        let values = [Value::I32(99)];
        let answer = if throws {
            Err(CallbackError::Exception(exception))
        } else {
            Ok(values.as_slice())
        };
        let result = run(reply.resume(answer));
        assert!(host.faults().cancel_read.is_none());
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        assert_eq!(store.global(global), Ok(Value::I32(7)));
        assert_eq!(result, Err(Error::Cancelled));
        assert_eq!(
            store.arguments(import(&pending)).unwrap().raw(),
            [Value::I32(33)]
        );
        assert_eq!((store.spent(), store.live()), before);
    }
    // A nested entry must validate the same caller before committing a
    // guest effect. Admission charges one unit for the empty argument list.
    let nested = store.entry(instance, "nested").unwrap();
    for rows in [9, 4] {
        let spent = store.spent();
        host.faults().cancel_read = Some((rows, 0, Arc::clone(&host.cancelled)));
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        let result = run(store.begin_invoke(nested, &[]));
        assert!(host.faults().cancel_read.is_none());
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        assert_eq!(store.global(global), Ok(Value::I32(7)));
        assert_eq!(result, Err(Error::Cancelled));
        assert_eq!(
            store.arguments(import(&pending)).unwrap().raw(),
            [Value::I32(33)]
        );
        assert_eq!((store.spent(), store.live()), (spent + 1, before.1));
    }
    assert_eq!(run(store.begin_invoke(nested, &[])), Ok(Step::Return));
    assert_eq!(store.global(global), Ok(Value::I32(98)));
    let reply = store.reply_to(ticket(&pending)).unwrap();
    assert_eq!(run(reply.resume(Ok(&[Value::I32(42)]))), Ok(Step::Return));
    assert_eq!(store.global(global), Ok(Value::I32(42)));
    assert_eq!(store.suspension_depth(), 0);
}

/// Unwinding the sixth frame must not hide a stop on the shortened
/// frame view and run another effect in the fifth frame.
#[test]
fn unwinding_stop_precedes_catch_effects() {
    use std::sync::Arc;

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/nested_unwind.raw.wat")),
        Limits::default(),
    )
    .unwrap();
    for stop in [true, false] {
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
        let entry = store.entry(i, "x").unwrap();
        let global = store.global_entry(i, "g").unwrap();
        let pending = run(store.begin_invoke(entry, &[])).unwrap();
        let before = store.spent();
        if stop {
            host.faults().cancel_read = Some((5, 0, Arc::clone(&host.cancelled)));
            host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        }
        let result = run(store.reply_to(ticket(&pending)).unwrap().resume(Ok(&[])));
        assert!(host.faults().cancel_read.is_none());
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        if stop {
            // The reply was already consumed. Only the throw and one unwind step ran.
            assert_eq!(result, Err(Error::Cancelled));
            assert_eq!(store.spent(), before + 2);
            assert_eq!(store.suspension_depth(), 0);
            assert_eq!(store.check(), Err(Error::InvalidState));
        } else {
            let next = result.unwrap();
            assert_eq!(store.global(global), Ok(Value::I32(99)));
            assert_eq!(
                run(store.reply_to(ticket(&next)).unwrap().resume(Ok(&[]))),
                Ok(Step::Return)
            );
        }
    }
}

/// A stop before issuance cannot publish the host key. A stop on the
/// next loan must leave an issued ticket available to its caller.
#[test]
fn stopped_suspension_cannot_issue_a_callback() {
    use std::sync::Arc;

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/exported_callback.wat")),
        Limits::default(),
    )
    .unwrap();
    for stop in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
        let entry = store.entry(i, "host").unwrap();
        let first = run(store.begin_invoke(entry, &[])).unwrap();
        for _ in 0..3 {
            assert!(matches!(
                run(store.begin_invoke(entry, &[])),
                Ok(Step::Call(_))
            ));
        }
        // The five-row prefix is read twice before the slot commits.
        let skip = if stop { 1 } else { 2 };
        host.faults().cancel_read = Some((5, skip, Arc::clone(&host.cancelled)));
        let answer = run(store.begin_invoke(entry, &[]));
        if stop {
            assert!(host.cancelled.load(SeqCst));
            assert_eq!(answer, Err(Error::Cancelled));
            host.cancelled.store(false, SeqCst);
            assert_eq!(store.check(), Err(Error::InvalidState));
        } else {
            let last = answer.unwrap();
            assert_eq!(import(&last).key(), 1);
            assert!(!host.cancelled.load(SeqCst));
            assert!(matches!(
                store.reply_to(ticket(&last)),
                Err(Error::Cancelled)
            ));
            assert!(host.cancelled.swap(false, SeqCst));
            store.reply_to(ticket(&last)).unwrap();
            store.abandon(ticket(&first)).unwrap();
            assert_eq!(store.suspension_depth(), 0);
        }
    }
}

/// A stop when selecting the reply leaves its ticket available. Both later
/// loans of the retained caller must observe a stop before continuing.
#[test]
fn stopped_retained_caller_cannot_resume_a_write() {
    use std::sync::Arc;

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/retained_write.wat")),
        Limits::default(),
    )
    .unwrap();
    for (rows, ordinal) in [(4, None), (4, Some(0)), (4, Some(1)), (5, Some(0))] {
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
        let entry = store.entry(i, "host").unwrap();
        let write = store.entry(i, "write").unwrap();
        let global = store.global_entry(i, "g").unwrap();
        let first = run(store.begin_invoke(entry, &[])).unwrap();
        for _ in 0..3 {
            assert!(matches!(
                run(store.begin_invoke(entry, &[])),
                Ok(Step::Call(_))
            ));
        }
        let next = run(store.begin_invoke(write, &[])).unwrap();
        let usage = (store.spent(), store.live());
        if let Some(ordinal) = ordinal {
            host.faults().cancel_read = Some((rows, ordinal, Arc::clone(&host.cancelled)));
        } else {
            // Revoking the ticket truncates its storage. The host can
            // stop there, then clear the stop during extent verification.
            host.faults().cancel_truncate = Some((0, Arc::clone(&host.cancelled)));
        }
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        let result = store
            .reply_to(ticket(&next))
            .and_then(|reply| run(reply.resume(Ok(&[]))));
        assert!(host.faults().cancel_read.is_none());
        assert!(host.faults().cancel_truncate.is_none());
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        assert_eq!(result, Err(Error::Cancelled));
        if rows == 4 {
            // The inner ticket is already retired. A stopped read of the
            // retained boundary must prevent the guest instruction.
            assert_eq!(store.suspension_depth(), 4);
            assert_eq!(store.check(), Err(Error::InvalidState));
            continue;
        }
        assert_eq!(store.global(global), Ok(Value::I32(1)));
        assert_eq!((store.spent(), store.live()), usage);
        assert_eq!(store.suspension_depth(), 5);
        // A nested invocation pays for admission, but a stopped first
        // loan of this caller must not consume or invalidate its ticket.
        host.faults().cancel_read = Some((rows, 0, Arc::clone(&host.cancelled)));
        assert_eq!(run(store.begin_invoke(entry, &[])), Err(Error::Cancelled));
        host.cancelled.store(false, SeqCst);
        assert_eq!((store.spent(), store.live()), (usage.0 + 1, usage.1));
        let reply = store.reply_to(ticket(&next)).unwrap();
        assert_eq!(run(reply.resume(Ok(&[]))), Ok(Step::Return));
        assert_eq!(store.global(global), Ok(Value::I32(99)));
        store.abandon(ticket(&first)).unwrap();
    }
}

/// Abandonment and traps cut the nested ticket, frame and label in order.
/// A stop inside either control cut must survive the next host read.
#[test]
fn interrupted_inner_write_preserves_late_stop() {
    use std::sync::Arc;

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/retained_write.wat")),
        Limits::default(),
    )
    .unwrap();
    for trapped in [false, true] {
        for cut in [None, Some(1), Some(2)] {
            let mut store = Store::new(&host, Policy::default());
            let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
            let write = store.entry(i, "write").unwrap();
            let global = store.global_entry(i, "g").unwrap();
            let first = run(store.begin_invoke(write, &[])).unwrap();
            let next = run(store.begin_invoke(write, &[])).unwrap();
            let usage = (store.spent(), store.live());
            host.faults().resume_read = Some(Arc::clone(&host.cancelled));
            host.faults().cancel_truncate = cut.map(|skip| (skip, Arc::clone(&host.cancelled)));
            let result = if trapped {
                let reply = store.reply_to(ticket(&next)).unwrap();
                run(reply.resume(Err(CallbackError::Trap(Trap::Unreachable)))).map(|_| ())
            } else {
                store.abandon(ticket(&next))
            };
            assert!(host.faults().cancel_truncate.is_none());
            host.faults().resume_read = None;
            assert!(!host.cancelled.load(SeqCst));
            assert_eq!((store.spent(), store.live()), usage);
            assert_eq!(store.suspension_depth(), 1);
            if cut.is_some() {
                assert_eq!(result, Err(Error::Cancelled));
                assert!(matches!(
                    store.reply_to(ticket(&first)),
                    Err(Error::InvalidState)
                ));
            } else {
                if trapped {
                    assert_eq!(result, Err(Error::Trap(Trap::Unreachable)));
                } else {
                    assert_eq!(result, Ok(()));
                }
                assert_eq!(store.global(global), Ok(Value::I32(1)));
                let reply = store.reply_to(ticket(&first)).unwrap();
                assert_eq!(run(reply.resume(Ok(&[]))), Ok(Step::Return));
                assert_eq!(store.global(global), Ok(Value::I32(99)));
            }
        }
    }
}
