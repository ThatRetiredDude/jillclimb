//! Example in-memory snapshot codec. A real host must bind the checkpoint,
//! module identities and stream together, authenticate them before restore,
//! bound codec work and storage, and authorize external identities anew.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::Ordering::SeqCst;

use jillclimb_wasm_host::{Bounded, Damage, Local, Reader, Saved, Stream, run, wat};
use willclimb::{
    Binding, Checkpoint, EqRef, Error, Extern, HostError, Instance, Limit, Limits, Policy, Record,
    Reference, Resource, SnapshotError, SnapshotWriter, Store, Trap, Value, parse,
};

const SOURCE: &str = include_str!("cases/source.wat");

const ALIAS: &str = include_str!("cases/alias.wat");

const HEAP: &str = include_str!("cases/heap.wat");

struct ShortImage<'a>(Reader<'a>, &'a Local);

impl willclimb::SnapshotReader for ShortImage<'_> {
    fn read(&mut self) -> Result<Option<Record<'_>>, SnapshotError> {
        let record = self.0.read()?;
        if let Some(Record::Bytes(bytes)) = record {
            self.1.faults().shift_on_length = Some(bytes.len());
        }
        Ok(record)
    }
}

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
    args: &[willclimb::HostValue],
) -> Result<Vec<willclimb::HostValue>, Error> {
    let export = store.entry(instance, name).unwrap();
    run(store.invoke(export, args)).map(|v| v.iter().collect::<Vec<_>>())
}

/// A writer must not clear a stop raised by the vacancy during either registration path.
#[test]
fn cancelled_catalog_append() {
    use jillclimb_wasm_host::AppendStop;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/empty.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut source = Store::new(&host, Policy::default());
    run(source.instantiate(&module, |_, _, _| None)).unwrap();
    let (checkpoint, stream) = snapshot(&source);
    let restore = || {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
    };
    for stop in [AppendStop::Vacancy, AppendStop::Write] {
        let mut store = Store::new(&host, Policy::default());
        host.faults().cancel_append = Some((0, stop, std::sync::Arc::clone(&host.cancelled)));
        assert_eq!(
            run(store.instantiate(&module, |_, _, _| None)).err(),
            Some(Error::Cancelled)
        );
        assert!(host.cancelled.swap(false, SeqCst));
        assert_eq!(
            run(store.instantiate(&module, |_, _, _| None)).err(),
            Some(Error::InvalidState)
        );
        host.faults().cancel_append = Some((0, stop, std::sync::Arc::clone(&host.cancelled)));
        assert_eq!(
            restore().err(),
            Some(SnapshotError::Runtime(Error::Cancelled))
        );
        assert!(host.cancelled.swap(false, SeqCst));
        let copy = restore().unwrap();
        assert_eq!(copy.snapshot(&mut Reader(&stream.0)).unwrap(), checkpoint);
    }
}

/// Resolver teardown cannot erase a stop raised while approving the instance.
#[test]
fn cancelled_approval() {
    struct Clear<'a>(&'a Local);
    impl Drop for Clear<'_> {
        fn drop(&mut self) {
            self.0.cancelled.store(false, SeqCst);
        }
    }
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/empty.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    host.faults().cancel_write = Some((1, std::sync::Arc::clone(&host.cancelled)));
    let clear = Clear(&host);
    let result = run(store.instantiate(&module, move |_, _, _| {
        let _guard = &clear;
        None
    }));
    assert!(!host.cancelled.load(SeqCst));
    assert_eq!(result.err(), Some(Error::Cancelled));
}

/// A constructor header can stop the restore. Its next header or
/// payload loan must not resume and publish that attempt.
#[test]
fn restored_constructor_loans() {
    use std::sync::Arc;

    let host = Local::default();
    let bytes = wat(include_str!("cases/initializer_owners.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let restore = || {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
    };
    let stop = &host.cancelled;
    host.faults().resume_read = Some(Arc::clone(stop));
    host.faults().cancel_read = Some((1, usize::MAX, Arc::clone(stop)));
    let healthy = restore().unwrap();
    let (_, remaining, _) = host.faults().cancel_read.take().unwrap();
    assert!(remaining < usize::MAX);
    let (expected, contents) = snapshot(&healthy);
    for skip in 0..usize::MAX - remaining {
        host.faults().cancel_read = Some((1, skip, Arc::clone(stop)));
        assert_eq!(
            restore().err(),
            Some(Error::Cancelled.into()),
            "read {skip}"
        );
        assert!(host.faults().cancel_read.is_none());
        stop.store(false, SeqCst);
        let (retry, actual) = snapshot(&restore().unwrap());
        assert_eq!(retry, expected);
        assert_eq!(actual.0, contents.0);
    }
}

/// Earlier objects cannot replace a freshly constructed immutable child.
#[test]
fn restored_initializer_children() {
    let host = Local::default();
    let source = wat(include_str!("cases/restored_initializer_children.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let root = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    call(&mut store, root, "update", &[]).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    for (child, other) in [
        (EqRef::Struct(2), EqRef::Struct(1)),
        (EqRef::Struct(1), EqRef::Struct(2)),
        (EqRef::Array(3), EqRef::Array(0)),
        (EqRef::Array(8), EqRef::Array(0)),
    ] {
        let mut changed = stream.0.clone();
        let slot = changed
            .iter_mut()
            .find(|r| matches!(r, Saved::Value(Value::Ref(Reference::Eq(id))) if *id == child))
            .unwrap();
        *slot = Saved::Value(Value::Ref(Reference::Eq(other)));
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
    let mut restored = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&restored).0, checkpoint);
    let root = restored.instance(0).unwrap();
    assert_eq!(
        call(&mut restored, root, "read", &[]).unwrap(),
        [Value::I32(0)]
    );
    assert_eq!(
        call(&mut restored, root, "passive", &[]).unwrap(),
        [Value::I32(1)]
    );
}

/// Reference conversions after a GC constructor preserve its immutable fields.
#[test]
fn wrapped_constructor_fields() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/wrapped_constructor_fields.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let expected = [7, 8, 0];
    for original in expected {
        let mut changed = stream.0.clone();
        let field = changed
            .iter_mut()
            .find(|r| **r == Saved::Value(Value::I32(original)))
            .unwrap();
        *field = Saved::Value(Value::I32(42));
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
    let mut restored = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&restored).0, checkpoint);
    let root = restored.instance(0).unwrap();
    assert_eq!(
        call(&mut restored, root, "read", &[]).unwrap(),
        expected.map(Value::I32)
    );
}

/// An external child keeps the identity and fixed fields of its constructor.
#[test]
fn wrapped_constructor_child() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/wrapped_constructor_child.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let expected = [0, 917, 1];
    for n in expected {
        let mut changed = stream.0.clone();
        let field = changed
            .iter_mut()
            .rfind(|r| **r == Saved::Value(Value::I32(n)))
            .unwrap();
        *field = Saved::Value(Value::I32(42));
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
    let mut restored = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&restored).0, checkpoint);
    let root = restored.instance(0).unwrap();
    assert_eq!(
        call(&mut restored, root, "read", &[]).unwrap(),
        expected.map(Value::I32)
    );
}

/// A passive constructor result cannot alias an earlier global or table
/// initializer, even if an intervening guest call created more objects.
#[test]
fn fresh_element_roots() {
    let host = Local::default();
    let source = wat(include_str!("cases/fresh_element_roots.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    for _ in 0..2 {
        let root = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        call(&mut store, root, "update", &[]).unwrap();
    }
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module, &module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut changed = stream.0.clone();
    let item = changed
        .iter_mut()
        .find(|r| matches!(r, Saved::Value(Value::Ref(Reference::Eq(EqRef::Struct(3))))))
        .unwrap();
    *item = Saved::Value(Value::Ref(Reference::Eq(EqRef::Struct(0))));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    let mut restored = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&restored).0, checkpoint);
    for i in 0..2 {
        let root = restored.instance(i).unwrap();
        assert_eq!(
            call(&mut restored, root, "read", &[]).unwrap(),
            [Value::I32(0)]
        );
    }
}

/// Only mutable slots can acquire references created after publication.
#[test]
fn immutable_reference_order() {
    let host = Local::default();
    let exceptions = include_str!("cases/immutable_reference_order.wat");
    let objects = include_str!("cases/immutable_reference_order_2.wat");
    let alternating = include_str!("cases/immutable_reference_order_3.wat");
    for (source, substitutions) in [
        (
            alternating,
            &[
                (0, Reference::Eq(EqRef::Struct(0))),
                (0, Reference::Eq(EqRef::Struct(1))),
            ][..],
        ),
        (
            exceptions,
            &[
                (0, Reference::Exn(willclimb::ExceptionId(0))),
                (0, Reference::Exn(willclimb::ExceptionId(1))),
            ][..],
        ),
        (
            objects,
            &[
                (0, Reference::Eq(EqRef::Struct(0))),
                (0, Reference::Eq(EqRef::Struct(1))),
                (1, Reference::InternalExtern(willclimb::WrappedId(0))),
            ][..],
        ),
    ] {
        let module = parse(&host, &wat(source), Limits::default()).unwrap();
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        for _ in 0..2 {
            call(&mut store, i, "wrap", &[]).unwrap();
        }
        assert_eq!(call(&mut store, i, "read", &[]), Ok(vec![Value::I32(1)]));
        let (saved, mut stream) = snapshot(&store);
        let slot = stream
            .0
            .iter()
            .position(|r| matches!(r, Saved::Value(Value::Ref(Reference::Null))))
            .unwrap();
        let restore = |stream: &Stream| {
            run(Store::restore(
                &host,
                Policy::default(),
                &saved,
                &[&module],
                &mut Reader(&stream.0),
                |_, _, _, _| None,
            ))
        };

        for &(offset, reference) in substitutions {
            stream.0[slot + offset] = Saved::Value(Value::Ref(reference));
            assert_eq!(restore(&stream).err(), Some(SnapshotError::Identity));
            stream.0[slot + offset] = Saved::Value(Value::Ref(Reference::Null));
        }
        let mut copy = restore(&stream).unwrap();
        assert_eq!(copy.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
        let i = copy.instance(0).unwrap();
        assert_eq!(call(&mut copy, i, "read", &[]), Ok(vec![Value::I32(1)]));
    }
}

/// A discarded import signature cannot satisfy a new link at the same slot.
#[test]
fn reused_import_type() {
    let host = Local::default();
    let source = parse(
        &host,
        &wat(include_str!("cases/reused_import_type.wat")),
        Limits::default(),
    )
    .unwrap();
    let first = parse(
        &host,
        &wat(include_str!("cases/reused_import_type_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let second = parse(
        &host,
        &wat(include_str!("cases/reused_import_type_3.wat")),
        Limits::default(),
    )
    .unwrap();
    for stale in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&source, |_, _, _| None)).unwrap();
        host.faults().stale_third = stale;
        assert_eq!(
            run(store.instantiate(&first, |_, _, _| None)),
            Err(Error::Unlinkable)
        );
        let result = run(store.instantiate(&second, |s, _, _| s.grant_export(i, "wrong")));
        if stale {
            assert_eq!(result, Err(Error::InvalidState));
        } else {
            assert_eq!(result, Err(Error::Unlinkable));
            let j = run(store.instantiate(&second, |s, _, _| s.grant_export(i, "good"))).unwrap();
            assert_eq!(call(&mut store, j, "call", &[]), Ok(vec![Value::I32(42)]));
        }
    }
}

/// Retrying a host import must never dispatch a grant from the rejected link.
#[test]
fn reused_import_key() {
    let host = Local::default();
    let source = parse(
        &host,
        &wat(include_str!("cases/reused_import_key.wat")),
        Limits::default(),
    )
    .unwrap();
    let bytes = wat(include_str!("cases/reused_import_key_2.wat"));
    let imports = parse(&host, &bytes, Limits::default()).unwrap();
    for stale in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        run(store.instantiate(&source, |_, _, _| None)).unwrap();
        host.faults().stale_third = stale;
        let first = run(store.instantiate(&imports, |s, _, name| {
            s.grant_host((name == "first").then_some(13)?)
        }));
        assert_eq!(first, Err(Error::Unlinkable));
        let retry = run(store.instantiate(&imports, |s, _, _| s.grant_host(99)));
        if stale {
            assert_eq!(retry, Err(Error::InvalidState));
        } else {
            let entry = store.entry(retry.unwrap(), "first").unwrap();
            assert!(matches!(
                run(store.begin_invoke(entry, &[])),
                Ok(willclimb::Step::Call(call)) if call.key() == 99
            ));
        }
    }
}

/// Reentering at the same depth on either side of a restore must not
/// accept a continuation abandoned before capture.
#[test]
fn native_reply_after_restore() {
    use willclimb::Step;
    use willclimb_engine::{bridge_identity, bridge_resume, bridge_suspension};

    let host = Local::default();
    let bytes = wat(include_str!("cases/reused_import_key_2.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |s, _, _| s.grant_host(99))).unwrap();
    let invoke = |s: &mut Store<'_, Local>| {
        let entry = s.entry(s.instance(0).unwrap(), "first").unwrap();
        let Step::Call(call) = run(s.begin_invoke(entry, &[])).unwrap() else {
            panic!("missing host callback");
        };
        assert_eq!(call.key(), 99);
        call
    };
    let first = invoke(&mut store);
    let stale = bridge_identity(first.suspension());
    store.abandon(first.suspension()).unwrap();
    let (saved, stream) = snapshot(&store);
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, key| Some(key),
    ))
    .unwrap();
    for s in [&mut store, &mut copy] {
        let current = invoke(s);
        let id = bridge_identity(current.suspension());
        let before = (s.spent(), s.live());
        assert_eq!(s.abandon(first.suspension()), Err(Error::Argument));
        assert_eq!(s.suspension_depth(), 1);
        assert_eq!(bridge_suspension(s, stale, 0), Err(Error::InvalidState));
        assert_eq!(bridge_suspension(s, id, 1), Err(Error::InvalidState));
        assert_eq!((s.spent(), s.live()), before);
        let ticket = bridge_suspension(s, id, 0).unwrap();
        let reply = s.reply_to(&ticket).unwrap();
        assert_eq!(run(bridge_resume(reply, Ok(&[]))), Ok(Step::Return));
        assert_eq!(bridge_suspension(s, id, 0), Err(Error::InvalidState));

        // Only the new invocation can authorize cleanup at the reused depth.
        let next = invoke(s);
        assert_eq!(s.abandon(&ticket), Err(Error::Argument));
        let current = bridge_suspension(s, bridge_identity(next.suspension()), 0).unwrap();
        s.abandon(&current).unwrap();
        assert_eq!(s.suspension_depth(), 0);
        snapshot(s);
    }
}

/// Moving canonical type rows must not let an i32 export return an i64.
#[test]
fn exchanged_type_identities() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/exchanged_type_identities.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (saved, stream) = snapshot(&store);
    assert_eq!(
        call(&mut store, i, "test", &[]),
        Err(Error::Trap(Trap::CastFailure))
    );

    let mut broken = Store::new(&host, Policy::default());
    host.faults().next = Some(Damage::SwapPrefix);
    let j = run(broken.instantiate(&module, |_, _, _| None)).unwrap();
    assert_eq!(call(&mut broken, j, "test", &[]), Err(Error::InvalidState));
    assert_eq!(
        broken.snapshot(&mut Stream::default()),
        Err(Error::InvalidState.into())
    );

    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let restored = copy.instance(i.index()).unwrap();
    assert_eq!(
        call(&mut copy, restored, "test", &[]),
        Err(Error::Trap(Trap::CastFailure))
    );
    assert_eq!((copy.spent(), copy.live()), (store.spent(), store.live()));
}

/// A transient short view cannot make a rejected link trim a prior export.
#[test]
fn truncated_link_base() {
    const SLOTS: usize = 5;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/truncated_link_base.wat")),
        Limits::default(),
    )
    .unwrap();
    let rejected = parse(
        &host,
        &wat(include_str!("cases/truncated_link_base_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let g = store.export(i, "g").unwrap();
    let before = (store.spent(), store.live());
    host.faults().short_once = Some(SLOTS);
    let result = run(store.instantiate(&rejected, |_, _, _| None));
    assert_eq!(host.faults().short_once.take(), None);
    assert_eq!(store.export(i, "g"), Ok(g));
    assert_eq!(result, Err(Error::InvalidState));
    assert_eq!((store.spent(), store.live()), before);
    assert_eq!(
        run(store.instantiate(&rejected, |_, _, _| None)),
        Err(Error::Unlinkable)
    );
    // A truncated view still fits "first". Require the installed extent
    // on the precise read that would issue its address.
    host.faults().short_once = Some(SLOTS);
    assert_eq!(
        store.export(i, "first"),
        Err(willclimb::ExportError::Runtime(Error::InvalidState))
    );
    store.export(i, "first").unwrap();
    let (saved, stream) = snapshot(&store);
    let copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let i = copy.instance(i.index()).unwrap();
    assert_eq!(copy.export(i, "g"), Ok(g));
    assert_eq!(
        copy.global(copy.global_entry(i, "g").unwrap()),
        Ok(Value::I32(42))
    );
}

/// Rejecting an instance before registration preserves callable exports
/// and leaves the same snapshot available to the host.
#[test]
fn instance_quota_admission() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/instance_quota_admission.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut policy = Policy::default();
    policy.set(Resource::Modules, Limit::Finite(1));
    let mut store = Store::new(&host, policy);
    let first = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let f = store.entry(first, "read").unwrap();
    let (before, stream) = snapshot(&store);
    assert_eq!(
        run(store.instantiate(&module, |_, _, _| None)),
        Err(Error::Limit(Resource::Modules))
    );
    assert_eq!(store.snapshot(&mut Reader(&stream.0)).unwrap(), before);
    assert_eq!(run(store.invoke(f, &[])).unwrap().raw(), [Value::I32(42)]);
}

/// A valid memory64 minimum can exceed the host byte address space.
/// Reject it without registering a partial instance or retiring the store.
#[test]
fn storage_extent_admission() {
    let host = Local::default();
    let first = parse(
        &host,
        &wat(include_str!("cases/empty.wat")),
        Limits::default(),
    )
    .unwrap();
    let bytes = wat(include_str!("cases/storage_extent_admission.wat"));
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
    let small = wat(include_str!("cases/maximum_memory.wat"));
    let first = parse(&host, &small, Limits::default()).unwrap();
    let bytes = wat(include_str!("cases/combined_extent.wat"));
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

/// A failed catalog parse cannot erase previous work or widen a saved
/// limit. Completing verification restores the original execution balance.
#[test]
fn failed_import_parse_keeps_its_debit() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/empty.wat"));
    let mut policy = Policy::permissive();
    policy.set(Resource::VerifyWork, Limit::Finite(bytes.len()));
    let (mut store, original) = Store::with_retention(&host, policy).unwrap();
    run(store.charge(3)).unwrap();
    let (saved, stream) = snapshot(&store);
    let mut import = willclimb::StoreImport::new(&host, Policy::permissive(), &saved).unwrap();
    let mut remaining = Limits::default();
    let mut bad = bytes.clone();
    bad[0] ^= 1;
    assert_eq!(
        import.parse(&bad, &mut remaining).err(),
        Some(willclimb::ParseError::Malformed)
    );
    assert_eq!(remaining.work, usize::MAX - bytes.len());
    assert_eq!(
        import.parse(&bytes, &mut Limits::default()).err(),
        Some(willclimb::ParseError::Limit)
    );
    let (mut restored, payer) =
        run(import.finish(&[], &mut Reader(&stream.0), |_, _, _, _| None)).unwrap();
    // Import on the same host creates fresh authority before any adapter debit.
    assert!(matches!(
        run(restored.admit_retention(&original, 1, 1)),
        Err(willclimb::Error::InvalidState)
    ));
    assert_eq!(restored.policy(), store.policy());
    assert_eq!(restored.spent(), store.spent());
    assert_eq!(restored.live(), store.live());
    run(restored.admit_retention(&payer, 1, 1))
        .unwrap()
        .publish(|| Ok(()))
        .unwrap();
    assert_eq!(restored.retained(), 1);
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
    let a = run(store.instantiate(&source, |s, ns, name| {
        s.grant_host((ns == "app" && name == "effect").then_some(1)?)
    }))
    .unwrap();
    call(&mut store, a, "seed", &[]).unwrap();
    let b = run(store.instantiate(&alias, |s, ns, name| {
        assert_eq!(ns, "a");
        s.grant_export(a, name)
    }))
    .unwrap();
    call(&mut store, b, "write", &[Value::I32(9)]).unwrap();
    assert_eq!(host.calls.load(SeqCst), 1);
    let (checkpoint, stream) = snapshot(&store);
    let mut reader = Reader(&stream.0);
    let mut refused = None;
    let denied = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &modules,
        &mut reader,
        |owner, _, _, _| {
            refused = Some(owner);
            None
        },
    ));
    assert_eq!(
        denied.err(),
        Some(SnapshotError::Runtime(Error::Unlinkable))
    );
    // Like a live resolver, a restored import cannot mask cancellation by
    // accepting or denying a key. A fresh reader can still retry below.
    for key in [None, Some(1)] {
        let stopped = run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &modules,
            &mut Reader(&stream.0),
            |_, _, _, _| {
                host.cancelled.store(true, SeqCst);
                key
            },
        ));
        assert_eq!(
            stopped.err(),
            Some(SnapshotError::Runtime(Error::Cancelled))
        );
        host.cancelled.store(false, SeqCst);
    }
    let mut authorized = 0;
    let mut clone = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &modules,
        &mut Reader(&stream.0),
        |owner, ns, name, key| {
            assert_eq!(
                (owner.index(), ns, name, key),
                (a.index(), "app", "effect", 1)
            );
            authorized += 1;
            Some(0)
        },
    ))
    .unwrap();
    assert_eq!(authorized, 1);
    assert_eq!(
        clone.export(a, "tag"),
        Err(willclimb::ExportError::Runtime(Error::Argument))
    );
    // A callback can remember the row even when it rejects authorization.
    let refused = refused.unwrap();
    assert_eq!(refused.index(), a.index());
    assert!(matches!(
        clone.grant_export(refused, "effect"),
        Some(Err(Error::Argument))
    ));
    let original_b = b;
    let a = clone.instance(a.index()).unwrap();
    let b = clone.instance(b.index()).unwrap();
    assert_eq!(clone.export(b, "tag"), Ok(clone.export(a, "tag").unwrap()));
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
        clone.global(clone.global_entry(a, "g").unwrap()),
        Ok(Value::I32(3))
    );
    assert_eq!(
        clone.memory(clone.memory_entry(a, "mem").unwrap()).unwrap()[0],
        3
    );
    assert_eq!(call(&mut store, original_b, "read", &[]).unwrap(), expected);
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
    let copy = clone.instance(instance.index()).unwrap();
    assert_eq!(
        call(&mut clone, copy, "read", &[]).unwrap(),
        [1, 1, 1, 7].map(Value::I32)
    );
    call(&mut clone, copy, "write", &[Value::I32(3)]).unwrap();
    assert_eq!(
        call(&mut clone, copy, "read", &[]).unwrap(),
        [1, 1, 1, 3].map(Value::I32)
    );
    assert_eq!(
        call(&mut store, instance, "read", &[]).unwrap(),
        [1, 1, 1, 7].map(Value::I32)
    );
}

/// Two checks can reuse the same type position for different signatures.
/// A discarded alias must not authorize a mismatched function reference.
#[test]
fn discarded_type_alias() {
    let host = Local::default();
    let source = parse(
        &host,
        &wat(include_str!("cases/discarded_type_alias.wat")),
        Limits::default(),
    )
    .unwrap();
    let compatible = parse(
        &host,
        &wat(include_str!("cases/concrete_import_collection_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let other = parse(
        &host,
        &wat(include_str!("cases/discarded_type_alias_2.wat")),
        Limits::default(),
    )
    .unwrap();
    for (link, replay) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&source, |_, _, _| None)).unwrap();
        let f = store.entry(i, "f").unwrap().value();
        run(store.check_import_global(&compatible, 0, f)).unwrap();
        // Restore the discarded third row only when its successor is appended.
        host.faults().stale_third = replay;
        host.faults().late_replay = replay;
        let (result, rejected) = if link {
            let mut imports = run(store.imports(&other)).unwrap();
            imports.immutable(f).unwrap();
            let result = run(imports.finish().unwrap().link()).map(|_| ());
            (result, Error::Unlinkable)
        } else {
            assert_eq!(store.begin_import_checks(&other), Ok(1));
            (
                run(store.check_import_global(&other, 0, f)),
                Error::Argument,
            )
        };
        if replay {
            assert_eq!(result, Err(Error::InvalidState));
        } else {
            assert_eq!(result, Err(rejected));
            run(store.check_import_global(&compatible, 0, f)).unwrap();
        }
    }
}

/// The same import list can supply a global value and a fresh host function.
#[test]
fn collect_host_function_with_value() {
    use willclimb::{HostValue, Step};

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/mixed_host_imports.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let mut imports = run(store.imports(&module)).unwrap();
    imports.immutable(HostValue::I32(23)).unwrap();
    host.cancelled.store(true, SeqCst);
    assert_eq!(imports.host_function(7), Err(Error::Cancelled));
    host.cancelled.store(false, SeqCst);
    imports.host_function(7).unwrap();
    let step = run(imports.finish().unwrap().link()).unwrap();
    let Step::Call(call) = step else {
        panic!("missing start callback")
    };
    assert_eq!(call.key(), 7);
    assert_eq!(store.argument(&call, 0), Ok(HostValue::I32(23)));
    let reply = store.reply_to(call.suspension()).unwrap();
    assert!(matches!(run(reply.resume(Ok(&[]))), Ok(Step::Instance(_))));
}

/// Rejected links can reuse the same module, owner and global address.
/// Replaying a discarded definition must not reveal its old value.
#[test]
fn rejected_global_definition() {
    use willclimb::{HostValue, Step};

    let host = Local::default();
    let source = parse(
        &host,
        &wat(include_str!("cases/concrete_import_collection.wat")),
        Limits::default(),
    )
    .unwrap();
    let target = parse(
        &host,
        &wat(include_str!("cases/rejected_global_definition.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let provider = run(store.instantiate(&source, |_, _, _| None)).unwrap();
    let mut imports = run(store.imports(&target)).unwrap();
    imports.immutable(HostValue::I32(17)).unwrap();
    // The function import rejects the link after installing the global.
    imports.immutable(HostValue::I32(0)).unwrap();
    host.faults().capture = 1;
    assert_eq!(
        run(imports.finish().unwrap().link()).err(),
        Some(Error::Unlinkable)
    );
    assert_eq!(host.faults().capture, 0);

    let function = store.grant_export(provider, "f").unwrap().unwrap();
    let mut imports = run(store.imports(&target)).unwrap();
    imports.immutable(HostValue::I32(23)).unwrap();
    imports.external(function).unwrap();
    let Step::Instance(i) = run(imports.finish().unwrap().link()).unwrap() else {
        panic!("instance")
    };
    let global = store.global_entry(i, "alias").unwrap();
    assert_eq!(store.global(global), Ok(HostValue::I32(23)));
    host.faults().show_revoked = true;
    assert_eq!(store.global(global), Err(Error::InvalidState));
    host.faults().show_revoked = false;
    assert_eq!(store.global(global), Ok(HostValue::I32(23)));
}

/// A refused append and its retry share the same batch and ordinal.
/// The host must never receive the refused grant for later replay.
#[test]
fn refused_collected_grant() {
    use willclimb::{HostValue, Step};

    let host = Local::default();
    let source = parse(
        &host,
        &wat(include_str!("cases/singleton_global_origin.wat")),
        Limits::default(),
    )
    .unwrap();
    let target = parse(
        &host,
        &wat(include_str!("cases/singleton_global_origin_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let [healthy, retried] = [false, true].map(|retry| {
        let mut store = Store::new(&host, Policy::default());
        let [first, second] = [17, 23].map(|n| {
            let global = run(store.new_global(&source, HostValue::I32(n))).unwrap();
            store.grant_global(global).unwrap().unwrap()
        });
        let mut imports = run(store.imports(&target)).unwrap();
        if retry {
            host.faults().next = Some(Damage::HideAppend);
            assert_eq!(imports.external(first), Err(Error::InvalidState));
        }
        imports.external(second).unwrap();
        let Step::Instance(i) = run(imports.finish().unwrap().link()).unwrap() else {
            panic!("instance")
        };
        assert_eq!(
            call(&mut store, i, "read", &[]).unwrap(),
            [HostValue::I32(23)]
        );
        (store.spent(), store.live())
    });
    assert_eq!(healthy, retried);
}

/// Replacing an abandoned collection must observe a stop on the old
/// prefix or its cut, even if the next host read clears the signal.
#[test]
fn abandoned_imports() {
    use std::sync::Arc;
    use willclimb::{HostValue, Step};

    let host = Local::default();
    let bytes = wat(include_str!("cases/singleton_global_origin_2.wat"));
    let target = parse(&host, &bytes, Limits::default()).unwrap();
    for cut in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        {
            let mut imports = run(store.imports(&target)).unwrap();
            imports.immutable(HostValue::I32(17)).unwrap();
        }
        let paid = (store.spent(), store.live());
        let admission = store.admit(&target).unwrap();
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        if cut {
            host.faults().cancel_truncate = Some((0, Arc::clone(&host.cancelled)));
        } else {
            host.faults().cancel_read = Some((1, 0, Arc::clone(&host.cancelled)));
        }
        assert_eq!(run(admission.collect()).err(), Some(Error::Cancelled));
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        assert_eq!((store.spent(), store.live()), (paid.0 + 1, paid.1));
        let mut imports = run(store.imports(&target)).unwrap();
        imports.immutable(HostValue::I32(23)).unwrap();
        let Step::Instance(i) = run(imports.finish().unwrap().link()).unwrap() else {
            panic!("instance")
        };
        assert_eq!(call(&mut store, i, "read", &[]).unwrap(), [Value::I32(23)]);
    }
}

/// Before another getter runs, stops on reflection and removal of the
/// previous type identities must be visible. A retry rebuilds the cache.
#[test]
fn stopped_import_types() {
    use std::sync::Arc;

    let host = Local::default();
    let source = parse(
        &host,
        &wat(include_str!("cases/concrete_import_collection.wat")),
        Limits::default(),
    )
    .unwrap();
    let bytes = wat(include_str!("cases/concrete_import_collection_2.wat"));
    let target = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&source, |_, _, _| None)).unwrap();
    let value = store.entry(i, "f").unwrap().value();
    let before = (store.spent(), store.live());
    host.faults().resume_read = Some(Arc::clone(&host.cancelled));
    for begin in [true, false] {
        host.faults().cancel_read = Some((bytes.len(), 0, Arc::clone(&host.cancelled)));
        let result = if begin {
            store.begin_import_checks(&target).map(|_| ())
        } else {
            run(store.check_import_global(&target, 0, value))
        };
        assert_eq!(result, Err(Error::Cancelled));
        host.cancelled.store(false, SeqCst);
        assert_eq!((store.spent(), store.live()), before);
    }
    run(store.check_import_global(&target, 0, value)).unwrap();
    let live = store.live();
    host.faults().cancel_truncate = Some((0, Arc::clone(&host.cancelled)));
    assert_eq!(store.begin_import_checks(&target), Err(Error::Cancelled));
    host.faults().resume_read = None;
    host.cancelled.store(false, SeqCst);
    run(store.check_import_global(&target, 1, value)).unwrap();
    assert_eq!(store.live(), live);
    assert_eq!(store.sources().unwrap().len(), 1);
}

/// Import checks share provisional types. After an abandoned collection,
/// another instance and its snapshot use only committed identities.
#[test]
fn concrete_import_collection() {
    let host = Local::default();
    let source = parse(
        &host,
        &wat(include_str!("cases/concrete_import_collection.wat")),
        Limits::default(),
    )
    .unwrap();
    let target = parse(
        &host,
        &wat(include_str!("cases/concrete_import_collection_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&source, |_, _, _| None)).unwrap();
    let value = store.entry(i, "f").unwrap().value();
    assert_eq!(store.begin_import_checks(&target), Ok(2));
    let start = store.spent();
    run(store.check_import_global(&target, 0, value)).unwrap();
    let mid = store.spent();
    run(store.check_import_global(&target, 1, value)).unwrap();
    assert!(store.spent() - mid < mid - start);
    assert_eq!(store.sources().unwrap().len(), 1);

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
    assert_eq!(
        run(cloned.check_import_global(&target, 0, value)),
        Err(Error::Argument)
    );
    for s in [&mut store, &mut cloned] {
        let value = s.entry(s.instance(0).unwrap(), "f").unwrap().value();
        assert_eq!(s.begin_import_checks(&target), Ok(2));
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
        let g = s.global_entry(i, "g").unwrap();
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
        assert_eq!(restored.global(g), Err(Error::Argument));
        let g = restored
            .global_entry(restored.instance(2).unwrap(), "g")
            .unwrap();
        let f = restored.entry(restored.instance(0).unwrap(), "f").unwrap();
        assert_eq!(restored.global(g).unwrap(), f.value());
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
    let (checkpoint, stream) = snapshot(&store);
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
    let parts = checkpoint.clone().into_parts();
    assert_eq!(
        Checkpoint::from_trusted_parts(parts.clone()),
        Ok(checkpoint.clone())
    );
    for version in [0, 6, 7, 8, 9, 10, 11, 12, 13, parts.version + 1, u32::MAX] {
        let mut bad = parts.clone();
        bad.version = version;
        assert_eq!(
            Checkpoint::from_trusted_parts(bad),
            Err(SnapshotError::Version)
        );
    }
    let mut header = stream.0.clone();
    // Older streams omit the retirement count, host-global origin or current charges.
    for version in [6, 7, 8, 9, 10, 11, 12, 13, usize::MAX] {
        header[0] = Saved::Count(version);
        assert_eq!(restore(&checkpoint, &header), Some(SnapshotError::Version));
    }
    header[0] = stream.0[0].clone();
    header[1] = Saved::Count(0);
    assert_eq!(restore(&checkpoint, &header), Some(SnapshotError::Identity));
    header[1] = stream.0[1].clone();
    // Modules, addresses, functions, tags and identities use the same
    // installation machinery as live linking. Reject truncated extents.
    for capacity in [2, 3, 4, 8, 12] {
        header[capacity] = Saved::Count(0);
        assert_eq!(restore(&checkpoint, &header), Some(SnapshotError::Identity));
        header[capacity] = stream.0[capacity].clone();
    }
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
            copy[n] = Saved::Value(Value::Ref(Reference::Eq(EqRef::Struct(usize::MAX))));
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
        &wat(include_str!("cases/snapshot_limits.wat")),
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

/// A literal on either side of a child belongs to the enclosing packed field.
#[test]
fn mixed_constructor_operands() {
    let host = Local::default();
    for (fields, body, index) in [
        (
            "eqref i8",
            include_str!("cases/leaf_before_byte.raw.wat"),
            1,
        ),
        ("i8 eqref", include_str!("cases/leaf_after_byte.raw.wat"), 0),
        (
            "i8 i64 eqref",
            include_str!("cases/leaf_after_wide.raw.wat"),
            0,
        ),
        (
            "eqref i64 i8",
            include_str!("cases/leaf_before_wide.raw.wat"),
            2,
        ),
    ] {
        let bytes = wat(&format!(
            include_str!("cases/mixed_constructor_operands.wat.in"),
            fields = fields,
            body = body,
            index = index
        ));
        let image = parse(&host, &bytes, Limits::default()).unwrap();
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&image, |_, _, _| None)).unwrap();
        assert_eq!(call(&mut store, i, "read", &[]).unwrap(), [Value::I32(84)]);
        let (saved, stream) = snapshot(&store);
        let restore = |records: &[Saved]| {
            let mut policy = Policy::default();
            policy.set(Resource::MemoryBytes, Limit::Finite(saved.memory));
            policy.set(Resource::Fuel, Limit::Finite(saved.fuel));
            run(Store::restore(
                &host,
                policy,
                &saved,
                &[&image],
                &mut Reader(records),
                |_, _, _, _| None,
            ))
        };
        let mut changed = stream.0.clone();
        *changed
            .iter_mut()
            .find(|r| matches!(r, Saved::Value(Value::I32(84))))
            .unwrap() = Saved::Value(Value::I32(27));
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
        let (again, records) = snapshot(&restore(&stream.0).unwrap());
        assert_eq!(again.memory, saved.memory);
        assert_eq!(again.fuel, saved.fuel);
        assert_eq!(records.0, stream.0);
    }
}

/// Direct calls need no declaration. Neither a saved import nor a table
/// element can turn their undeclared target into a function reference.
#[test]
fn undeclared_function_aliases() {
    let host = Local::default();
    let provider = parse(
        &host,
        &wat(include_str!("cases/undeclared_function_aliases.wat")),
        Limits::default(),
    )
    .unwrap();
    let consumer = parse(
        &host,
        &wat(include_str!("cases/undeclared_function_aliases_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&provider, |_, _, _| None)).unwrap();
    let j = run(store.instantiate(&consumer, |s, _, name| s.grant_export(i, name))).unwrap();
    let mut stream = Stream::default();
    let checkpoint = store.snapshot(&mut stream).unwrap();
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&provider, &consumer],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let private = willclimb::FuncAddr(0);
    for import in [true, false] {
        let mut forged = stream.0.clone();
        let addr = forged
            .iter_mut()
            .find_map(|r| match r {
                Saved::Binding(Binding::Store(Extern::Func(addr))) if import => Some(addr),
                Saved::Value(Value::Ref(Reference::Func(addr))) if !import => Some(addr),
                _ => None,
            })
            .unwrap();
        assert_ne!(*addr, private);
        *addr = private;
        assert_eq!(restore(&forged).err(), Some(SnapshotError::Identity));
    }
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!((copy.spent(), copy.live()), (store.spent(), store.live()));
    let j = copy.instance(j.index()).unwrap();
    let f = copy.entry(j, "f").unwrap();
    assert_eq!(
        run(copy.invoke(f, &[])).unwrap().get(0),
        Some(Value::I32(7))
    );
}

/// Two imports of one host function in the same instance yield one
/// authorization and keep one function identity after rebinding.
#[test]
fn alias_in_first_instance() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/alias_in_first_instance.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let wrong_key = run(store.instantiate(&module, |s, _, name| match name {
        "one" => s.grant_host(1),
        "two" => s.grant_host_alias(willclimb::FuncAddr(0), 2),
        _ => None,
    }));
    assert_eq!(wrong_key, Err(Error::Unlinkable));
    let id = run(store.instantiate(&module, |s, _, name| match name {
        "one" => s.grant_host(1),
        "two" => s.grant_host_alias(willclimb::FuncAddr(0), 1),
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
    let id = restored.instance(id.index()).unwrap();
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

/// A malformed non-function binding must never request a host capability.
#[test]
fn host_key_for_memory() {
    let host = Local::default();
    let producer = parse(
        &host,
        &wat(include_str!("cases/host_key_for_memory.wat")),
        Limits::default(),
    )
    .unwrap();
    let consumer = parse(
        &host,
        &wat(include_str!("cases/host_key_for_memory_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let id = run(store.instantiate(&producer, |_, _, _| None)).unwrap();
    run(store.instantiate(&consumer, |store, _, name| store.grant_export(id, name))).unwrap();
    let (checkpoint, mut stream) = snapshot(&store);
    let record = stream
        .0
        .iter_mut()
        .find(|r| matches!(r, Saved::Binding(_)))
        .unwrap();
    *record = Saved::Binding(Binding::Host(7));
    let mut calls = 0;
    let result = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &[&producer, &consumer],
        &mut Reader(&stream.0),
        |_, _, _, key| {
            calls += 1;
            Some(key)
        },
    ));
    assert_eq!(result.err(), Some(SnapshotError::Identity));
    assert_eq!(calls, 0);
}

/// A terminal codec callback cannot clear cancellation from the last record.
#[test]
fn cancellation_before_eof() {
    struct Terminal<'a> {
        host: &'a Local,
        reader: Reader<'a>,
    }

    impl willclimb::SnapshotReader for Terminal<'_> {
        fn read(&mut self) -> Result<Option<Record<'_>>, SnapshotError> {
            self.host.cancelled.store(self.reader.0.len() == 1, SeqCst);
            self.reader.read()
        }
    }

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/one_function.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (saved, stream) = snapshot(&store);
    let mut terminal = Terminal {
        host: &host,
        reader: Reader(&stream.0),
    };
    let result = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut terminal,
        |_, _, _, _| None,
    ));
    assert_eq!(result.err(), Some(SnapshotError::Runtime(Error::Cancelled)));
    assert!(host.cancelled.swap(false, SeqCst));
    let restored = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(snapshot(&restored).0, saved);
}

// Both entry points must finish the authorization callback before publishing a store.
#[test]
fn authorizer_teardown_can_cancel_restore() {
    struct Grant<'a>(&'a Local, bool);
    impl Drop for Grant<'_> {
        fn drop(&mut self) {
            if self.1 {
                self.0.cancelled.store(true, SeqCst);
            }
        }
    }

    let host = Local::default();
    let module = parse(&host, &wat(SOURCE), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let (saved, stream) = snapshot(&store);
    for staged in [false, true] {
        for cancel in [true, false] {
            let grant = Grant(&host, cancel);
            let authorize = move |_: Instance, _: &str, _: &str, key| {
                let _keep = &grant;
                Some(key)
            };
            let mut reader = Reader(&stream.0);
            let policy = Policy::default();
            let result = if staged {
                let import = willclimb::StoreImport::new(&host, policy, &saved).unwrap();
                run(import.finish(&[&module], &mut reader, authorize)).map(|(store, _)| store)
            } else {
                run(Store::restore(
                    &host,
                    policy,
                    &saved,
                    &[&module],
                    &mut reader,
                    authorize,
                ))
            };
            assert_eq!(host.cancelled.swap(false, SeqCst), cancel);
            if cancel {
                assert_eq!(result.err(), Some(SnapshotError::Runtime(Error::Cancelled)));
            } else {
                let restored = result.unwrap();
                assert_eq!(restored.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
            }
        }
    }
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
    let module = parse(
        &host,
        &wat(include_str!("cases/one_function.wat")),
        Limits::default(),
    )
    .unwrap();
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
    let mut empty = checkpoint.clone().into_parts();
    empty.memory = 0;
    let empty = Checkpoint::from_trusted_parts(empty).unwrap();
    let before = host.reservations();
    assert_eq!(
        restore(Policy::permissive(), &empty),
        Some(SnapshotError::Identity)
    );
    assert_eq!(host.reservations(), before);
    for delta in [-1, 1] {
        let mut bad = checkpoint.clone().into_parts();
        bad.bytes = checkpoint.bytes.checked_add_signed(delta).unwrap();
        let bad = Checkpoint::from_trusted_parts(bad).unwrap();
        assert_eq!(
            restore(Policy::default(), &bad),
            Some(SnapshotError::Identity)
        );
        let mut bad = checkpoint.clone().into_parts();
        bad.memory = checkpoint.memory.checked_add_signed(delta).unwrap();
        let bad = Checkpoint::from_trusted_parts(bad).unwrap();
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
        &wat(include_str!("cases/packed_fields.wat")),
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
    // An impossible object shape must not ask the host for any cells.
    for (pos, count) in [(cell - 2, 1), (cell - 2, 2), (cell - 1, 1)] {
        let mut changed = stream.0.clone();
        changed[pos] = Saved::Count(count);
        let mut reader = Reader(&changed);
        let result = run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut reader,
            |_, _, _, _| None,
        ));
        assert_eq!(result.err(), Some(SnapshotError::Identity));
        assert_eq!(reader.0.len(), changed.len() - cell);
    }
    assert_eq!(restore(&stream.0), None);
    for (pos, replacement) in [
        (cell - 2, Saved::Count(1)),
        (cell - 1, Saved::Count(usize::MAX)),
    ] {
        let mut changed = stream.0.clone();
        changed[pos] = replacement;
        assert_eq!(restore(&changed), Some(SnapshotError::Identity));
    }
    for (pos, invalid) in [
        (cell, Value::I32(256)),
        (cell, Value::I32(-1)),
        (cell, Value::I64(200)),
        (cell + 1, Value::I32(65536)),
        (cell + 1, Value::I32(-1)),
        (cell + 1, Value::F32(50000)),
    ] {
        let mut changed = stream.0.clone();
        changed[pos] = Saved::Value(invalid);
        let mut reader = Reader(&changed);
        let result = run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut reader,
            |_, _, _, _| None,
        ));
        assert_eq!(result.err(), Some(SnapshotError::Identity));
        assert_eq!(reader.0.len(), changed.len() - pos - 1);
    }
    assert_eq!(restore(&stream.0), None);
}

/// A codec cannot resurrect a segment unconditionally retired during instantiation.
#[test]
fn segment_retirement() {
    check_retirement(
        include_str!("cases/wide_offset_one.raw.wat"),
        include_str!("cases/offset_zero.raw.wat"),
    );
    // An immutable offset is fixed even when the initializer reads it indirectly.
    check_retirement(
        include_str!("cases/wide_data_global.raw.wat"),
        include_str!("cases/table_global.raw.wat"),
    );
    // Computed offsets cannot excuse a live segment when none survived.
    check_retirement(
        include_str!("cases/computed_data_offset.raw.wat"),
        include_str!("cases/computed_table_offset.raw.wat"),
    );
}

fn check_retirement(data: &str, table: &str) {
    let host = Local::default();
    let source = wat(&format!(
        include_str!("cases/check_retirement.wat.in"),
        data = data,
        table = table
    ));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    assert_eq!(
        call(&mut store, instance, "replay", &[]),
        Err(Error::Trap(Trap::TableBounds))
    );
    let (checkpoint, stream) = snapshot(&store);
    assert_eq!(checkpoint.unretired, 0);
    let restore = |items: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(items),
            |_, _, _, _| None,
        ))
    };
    let table = stream
        .0
        .iter()
        .position(|r| matches!(r, Saved::Value(Value::Ref(Reference::Func(_)))))
        .unwrap();
    for i in [4, 2, 1] {
        let mut bad = stream.0.clone();
        assert!(matches!(bad[table + i], Saved::Count(0)));
        bad[table + i] = Saved::Count(1);
        assert_eq!(restore(&bad).err(), Some(SnapshotError::Identity));
    }
    let mut recovered = restore(&stream.0).unwrap();
    let inst = recovered.instance(0).unwrap();
    assert_eq!(
        call(&mut recovered, inst, "replay", &[]),
        Err(Error::Trap(Trap::TableBounds))
    );
}

/// One required growth fixes the initial extent, but a second can follow a trap.
#[test]
fn segment_retirement_after_required_growth() {
    required_growth(2, None);
    // A mirror fixes the only positive growth despite a zero-page advance.
    required_growth(2, Some(0));
    required_growth(0, Some(2));
}

fn required_growth(before: usize, after_mirror: Option<usize>) {
    let host = Local::default();
    let module = |source| parse(&host, &wat(source), Limits::default()).unwrap();
    let provider = module(include_str!("cases/required_growth.wat"));
    let witness = module(include_str!("cases/required_growth_2.wat"));
    let consumer = module(include_str!("cases/required_growth_3.wat"));
    let mut store = Store::new(&host, Policy::default());
    let a = run(store.instantiate(&provider, |_, _, _| None)).unwrap();
    let once = store.memory_entry(a, "once").unwrap();
    let twice = store.memory_entry(a, "twice").unwrap();
    run(store.memory_grow(once, before)).unwrap();
    if let Some(after) = after_mirror {
        let len = store.memory(once).unwrap().len();
        let id = willclimb::MirrorId::new(0, 0).unwrap();
        let mut bytes = climb_buffer_bytes::Bytes::new(id, Some(vec![0; len]));
        let mut peer = None;
        let loan =
            climb_buffer_bytes::private_mirror(id, false, &mut peer, bytes.mirror(len).unwrap());
        willclimb_engine::BridgeMemory::new(&mut store, once)
            .unwrap()
            .sync_bound(loan, willclimb::SyncDirection::Refresh)
            .unwrap();
        run(store.memory_grow(once, after)).unwrap();
    }
    run(store.memory_grow(twice, 1)).unwrap();
    run(store.instantiate(&witness, |s, _, name| s.grant_export(a, name))).unwrap();
    assert_eq!(
        run(store.instantiate(&consumer, |s, _, name| s.grant_export(a, name))).err(),
        Some(Error::Trap(Trap::MemoryBounds))
    );
    run(store.memory_grow(twice, 1)).unwrap();
    let (saved, stream) = snapshot(&store);
    let restore = |items: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&provider, &witness, &consumer],
            &mut Reader(items),
            |_, _, _, _| None,
        ))
    };
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&copy).0, saved);
    let instance = copy.instance(2).unwrap();
    assert_eq!(
        call(&mut copy, instance, "use", &[]).unwrap(),
        [willclimb::HostValue::I32(42)]
    );
    let mut bad = stream.0;
    let slot = bad
        .iter_mut()
        .rfind(|r| matches!(r, Saved::Binding(_)))
        .unwrap();
    *slot = Saved::Binding(Binding::Store(store.export(a, "once").unwrap()));
    assert_eq!(restore(&bad).err(), Some(SnapshotError::Identity));
}

/// Every import constrains the initial extent of all later aliases of its block.
#[test]
fn aliased_segment_retirement() {
    for (source, trap, target) in [
        (
            include_str!("cases/aliased_segment_retirement.wat"),
            Trap::MemoryBounds,
            "large",
        ),
        (
            include_str!("cases/aliased_segment_retirement_2.wat"),
            Trap::TableBounds,
            "full",
        ),
    ] {
        let host = Local::default();
        let module = |source| parse(&host, &wat(source), Limits::default()).unwrap();
        let provider = module(include_str!("cases/aliased_segment_retirement_3.wat"));
        let witness = module(include_str!("cases/aliased_segment_retirement_4.wat"));
        let consumer = module(source);
        let mut store = Store::new(&host, Policy::default());
        let a = run(store.instantiate(&provider, |_, _, _| None)).unwrap();
        let null = willclimb::HostValue::Ref(willclimb::HostRef::NULL);
        let mem = store.memory_entry(a, "large").unwrap();
        let tab = store.table_entry(a, "full").unwrap();
        run(store.memory_grow(mem, 1)).unwrap();
        run(store.table_grow(tab, 1, null)).unwrap();
        run(store.instantiate(&witness, |s, _, name| s.grant_export(a, name))).unwrap();
        assert_eq!(
            run(store.instantiate(&consumer, |s, _, name| s.grant_export(a, name))).err(),
            Some(Error::Trap(trap))
        );
        let (saved, stream) = snapshot(&store);
        let restore = |items: &[Saved]| {
            run(Store::restore(
                &host,
                Policy::default(),
                &saved,
                &[&provider, &witness, &consumer],
                &mut Reader(items),
                |_, _, _, _| None,
            ))
        };
        // Change only the last grant. Both names are exported, but the
        // stronger import proved the chosen initializer could not trap.
        let mut bad = stream.0.clone();
        let slot = bad
            .iter_mut()
            .rfind(|r| matches!(r, Saved::Binding(_)))
            .unwrap();
        *slot = Saved::Binding(Binding::Store(store.export(a, target).unwrap()));
        assert_eq!(
            restore(&bad).map(|mut copy| {
                let instance = copy.instance(2).unwrap();
                call(&mut copy, instance, "use", &[])
            }),
            Err(SnapshotError::Identity)
        );
        let mut copy = restore(&stream.0).unwrap();
        assert_eq!(snapshot(&copy).0, saved);
        let instance = copy.instance(2).unwrap();
        assert_eq!(
            call(&mut copy, instance, "use", &[]),
            Err(Error::Trap(trap))
        );
    }
}

/// A weaker import minimum cannot justify resurrecting a retired segment.
#[test]
fn imported_segment_retirement() {
    let host = Local::default();
    let module = |source| parse(&host, &wat(source), Limits::default()).unwrap();
    let provider = module(include_str!("cases/imported_segment_retirement.wat"));
    let consumer = module(include_str!("cases/imported_segment_retirement_2.wat"));
    let mut store = Store::new(&host, Policy::default());
    let a = run(store.instantiate(&provider, |_, _, _| None)).unwrap();
    let b = run(store.instantiate(&consumer, |s, _, name| s.grant_export(a, name))).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let restore = |items: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&provider, &consumer],
            &mut Reader(items),
            |_, _, _, _| None,
        ))
    };
    let item = stream
        .0
        .iter()
        .rposition(|r| matches!(r, Saved::Value(Value::Ref(Reference::Func(_)))))
        .unwrap();
    for (at, name, trap) in [
        (item - 2, "data", Trap::MemoryBounds),
        (item - 1, "elem", Trap::TableBounds),
    ] {
        let mut bad = stream.0.clone();
        assert_eq!(bad[at], Saved::Count(0));
        bad[at] = Saved::Count(1);
        assert_eq!(
            restore(&bad).map(|mut copy| {
                let instance = copy.instance(b.index()).unwrap();
                call(&mut copy, instance, name, &[])
            }),
            Err(SnapshotError::Identity)
        );
        let mut restored = restore(&stream.0).unwrap();
        assert_eq!(
            (restored.live(), restored.spent()),
            (store.live(), store.spent())
        );
        let instance = restored.instance(b.index()).unwrap();
        assert_eq!(
            call(&mut restored, instance, name, &[]),
            Err(Error::Trap(trap))
        );
    }
    // A table grown after a trap cannot prove the initializer once fit.
    let empty = module(include_str!("cases/imported_segment_retirement_3.wat"));
    let mut trapped = Store::new(&host, Policy::default());
    let a = run(trapped.instantiate(&empty, |_, _, _| None)).unwrap();
    assert_eq!(
        run(trapped.instantiate(&consumer, |s, _, name| s.grant_export(a, name))).err(),
        Some(Error::Trap(Trap::TableBounds))
    );
    let table = trapped.table_entry(a, "t").unwrap();
    let null = willclimb::HostValue::Ref(willclimb::HostRef::NULL);
    assert_eq!(
        run(trapped.table_grow(table, 1, null)),
        Ok(willclimb::Growth::Previous(0))
    );
    let (saved, stream) = snapshot(&trapped);
    // An interrupted initializer cannot lose its remaining active extents.
    assert_eq!(saved.unretired, 2);
    let mut lost = stream.0.clone();
    let item = lost
        .iter()
        .rposition(|r| matches!(r, Saved::Value(Value::Ref(Reference::Func(_)))))
        .unwrap();
    assert_eq!(lost[item - 1], Saved::Count(1));
    lost[item - 1] = Saved::Count(0);
    assert_eq!(
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&empty, &consumer],
            &mut Reader(&lost),
            |_, _, _, _| None,
        ))
        .err(),
        Some(SnapshotError::Identity)
    );
    let copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&empty, &consumer],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(snapshot(&copy).0, saved);
}

/// Initializer checks share the existing segment read and its verification limit.
#[test]
fn segment_verification_work() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/segment_verification_work.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (saved, stream) = snapshot(&store);
    let restore = |limit| {
        let mut policy = Policy::default();
        policy.set(Resource::VerifyWork, Limit::Finite(limit));
        policy.set(Resource::MemoryBytes, Limit::Finite(saved.memory));
        policy.set(Resource::Fuel, Limit::Finite(saved.fuel));
        run(Store::restore(
            &host,
            policy,
            &saved,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
    };
    // The image comparison pays for both segment reads.
    for limit in [0, bytes.len() - 1] {
        assert_eq!(
            restore(limit).err(),
            Some(SnapshotError::Runtime(Error::Limit(Resource::VerifyWork)))
        );
    }
    for limit in [bytes.len(), usize::MAX] {
        let copy = restore(limit).unwrap();
        assert_eq!((copy.live(), copy.spent()), (store.live(), store.spent()));
    }
}

/// A segment after a trapped initializer can still be live.
#[test]
fn trapped_segment_retirement() {
    for (offset, data, trap) in [
        (
            include_str!("cases/offset_two.raw.wat"),
            "0",
            Trap::TableBounds,
        ),
        (
            include_str!("cases/imported_offset.raw.wat"),
            "0",
            Trap::TableBounds,
        ),
        (
            include_str!("cases/computed_offset_two.raw.wat"),
            "0",
            Trap::TableBounds,
        ),
        (
            include_str!("cases/offset_zero.raw.wat"),
            "-1",
            Trap::MemoryBounds,
        ),
        (
            include_str!("cases/computed_offset_zero.raw.wat"),
            "-1",
            Trap::MemoryBounds,
        ),
    ] {
        let host = Local::default();
        let source = wat(&format!(
            include_str!("cases/trapped_segment_retirement.wat.in"),
            offset = offset,
            data = data
        ));
        let module = parse(&host, &source, Limits::default()).unwrap();
        let mut store = Store::new(&host, Policy::default());
        assert_eq!(
            run(store.instantiate(&module, |_, _, _| None)).err(),
            Some(Error::Trap(trap))
        );
        let (checkpoint, stream) = snapshot(&store);
        // Even at the right total, a later data trap cannot preserve an
        // earlier declarative segment, even after a computed offset.
        if matches!(trap, Trap::MemoryBounds) {
            assert_eq!(checkpoint.unretired, 1);
            let mut swapped = stream.0.clone();
            let table = swapped
                .iter()
                .position(|r| matches!(r, Saved::Value(Value::Ref(Reference::Func(_)))))
                .unwrap();
            assert_eq!(swapped[table + 1], Saved::Count(1));
            assert_eq!(swapped[table + 4], Saved::Count(0));
            swapped.swap(table + 1, table + 4);
            assert_eq!(
                run(Store::restore(
                    &host,
                    Policy::default(),
                    &checkpoint,
                    &[&module],
                    &mut Reader(&swapped),
                    |_, _, _, _| None,
                ))
                .err(),
                Some(SnapshotError::Identity)
            );
        }
        let restored = run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
        .unwrap();
        assert_eq!(snapshot(&restored).0, checkpoint);
    }
}

/// A matching position check cannot excuse an impossible trap at a nested offset.
#[test]
fn computed_retirement_prefix() {
    const P: u128 = 0x1_ad93_d235_94c9_35a9;
    let host = Local::default();
    let source = wat(&format!(
        include_str!("cases/computed_retirement_prefix.wat.in"),
        include_str!("cases/data_c.wat").repeat(30),
        include_str!("cases/data_d.wat").repeat(34)
    ));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    assert_eq!(
        run(store.instantiate(&module, |_, _, _| None)).err(),
        Some(Error::Trap(Trap::MemoryBounds))
    );
    // Two survivor runs keep the scattered flag valid after the coordinated edit.
    let trapped = store.instance(0).unwrap();
    call(&mut store, trapped, "scatter", &[]).unwrap();
    let (saved, stream) = snapshot(&store);
    assert!(saved.scattered);
    let restore = |items: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module],
            &mut Reader(items),
            |_, _, _, _| None,
        ))
    };
    let mut bad = stream.0.clone();
    let first = bad
        .iter()
        .position(|r| matches!(r, Saved::Bytes(b) if b.len() == 65_536))
        .unwrap()
        + 1;
    // (1 + x) times the position polynomial flips 22 retired and 22 live slots.
    for (i, record) in bad[first..first + 66].iter_mut().enumerate() {
        if (P ^ (P << 1)) & (1 << i) != 0 {
            let Saved::Count(n) = record else {
                unreachable!()
            };
            *n ^= 1;
        }
    }
    assert_eq!(restore(&bad).err(), Some(SnapshotError::Identity));
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&copy).0, saved);
    let i = copy.instance(0).unwrap();
    assert_eq!(
        call(&mut copy, i, "use", &[]),
        Err(Error::Trap(Trap::MemoryBounds))
    );
}

/// A live data segment cannot revive an earlier one at a computed offset.
/// Exercise the last bitmap slot and the first larger ordinal.
#[test]
fn relocated_segments() {
    for (prefix, padding, moved) in [(0, 0, 1), (0, 62, 1), (0, 63, 1), (64, 0, 2)] {
        let host = Local::default();
        let source = wat(&format!(
            include_str!("cases/relocated_segments.wat.in"),
            include_str!("cases/offset_one_data.wat").repeat(prefix),
            include_str!("cases/computed_offset_data.wat").repeat(moved - 1),
            include_str!("cases/offset_one_data.wat").repeat(padding)
        ));
        let module = parse(&host, &source, Limits::default()).unwrap();
        let mut store = Store::new(&host, Policy::default());
        assert_eq!(
            run(store.instantiate(&module, |_, _, _| None)).err(),
            Some(Error::Trap(Trap::MemoryBounds))
        );
        let (saved, stream) = snapshot(&store);
        assert_eq!(saved.unretired, 2);
        let restore = |items: &[Saved]| {
            run(Store::restore(
                &host,
                Policy::default(),
                &saved,
                &[&module],
                &mut Reader(items),
                |_, _, _, _| None,
            ))
        };
        let mut bad = stream.0.clone();
        let first = bad
            .iter()
            .position(|r| matches!(r, Saved::Bytes(b) if b.len() == 65_536))
            .unwrap()
            + 1
            + prefix;
        let live = first + padding + moved;
        // The ordinal XOR cannot distinguish 64 and 65 from 66 and 67.
        for i in 0..moved {
            assert_eq!(bad[first + i], Saved::Count(0));
            assert_eq!(bad[live + i], Saved::Count(1));
            bad.swap(first + i, live + i);
        }
        assert_eq!(restore(&bad).err(), Some(SnapshotError::Identity));
        let mut copy = restore(&stream.0).unwrap();
        assert_eq!(snapshot(&copy).0, saved);
        let i = copy.instance(0).unwrap();
        assert_eq!(
            call(&mut copy, i, "use", &[]),
            Err(Error::Trap(Trap::MemoryBounds))
        );
    }
}

/// The same count and position mask cannot split a single surviving run.
#[test]
fn contiguous_segments() {
    let host = Local::default();
    let mut content = String::from(include_str!("cases/contiguous_segments.raw.wat"));
    for i in 1..66 {
        let n = if i == 31 { -1 } else { 0 };
        content.push_str(&format!(include_str!("cases/indexed_data.wat.in"), n = n));
    }
    content.push(')');
    let source = wat(&content);
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    assert_eq!(
        run(store.instantiate(&module, |_, _, _| None)).err(),
        Some(Error::Trap(Trap::MemoryBounds))
    );
    let (saved, stream) = snapshot(&store);
    let restore = |items: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module],
            &mut Reader(items),
            |_, _, _, _| None,
        ))
    };
    let mut copy = restore(&stream.0).unwrap();
    let i = copy.instance(0).unwrap();
    assert_eq!(
        call(&mut copy, i, "use", &[]),
        Err(Error::Trap(Trap::MemoryBounds))
    );
    let mut bad = stream.0.clone();
    let off = bad
        .iter()
        .position(|s| matches!(s,Saved::Bytes(bytes) if bytes.len()==65536))
        .unwrap()
        + 1;
    // The Jones polynomial times (1 + x) toggles 22 slots on each side.
    let p: u128 = 0x1_ad93_d235_94c9_35a9;
    let q = p ^ (p << 1);
    for i in 0..66 {
        assert_eq!(bad[off + i], Saved::Count(usize::from(i >= 31)));
        if q & (1 << i) != 0 {
            bad[off + i] = Saved::Count(usize::from(i < 31));
        }
    }
    assert_eq!(restore(&bad).err(), Some(SnapshotError::Identity));
}

/// Retired segments separate two surviving runs across instances.
#[test]
fn scattered_segments() {
    let host = Local::default();
    let source = wat(include_str!("cases/scattered_segments.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    assert_eq!(
        run(store.instantiate(&module, |_, _, _| None)).err(),
        Some(Error::Trap(Trap::MemoryBounds))
    );
    // An empty segment inside the first run cannot split it.
    assert!(!snapshot(&store).0.scattered);
    assert_eq!(
        run(store.instantiate(&module, |_, _, _| None)).err(),
        Some(Error::Trap(Trap::MemoryBounds))
    );
    let (saved, stream) = snapshot(&store);
    assert!(saved.scattered);
    let admitted = Checkpoint::from_trusted_parts(saved.clone().into_parts()).unwrap();
    let copy = run(Store::restore(
        &host,
        Policy::default(),
        &admitted,
        &[&module, &module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(snapshot(&copy).0, saved);
}

/// Restored memories contain whole pages within declared limits. A passive
/// segment must be intact or dropped even when the memory uses i64 addresses.
#[test]
fn memory_and_segment_lengths() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/memory_and_segment_lengths.wat")),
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
        let mut bad = checkpoint.clone().into_parts();
        bad.bytes = bad.bytes - page + len;
        let bad = Checkpoint::from_trusted_parts(bad).unwrap();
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
    let mut bytes = wat(include_str!("cases/empty.wat"));
    // An inert custom section with an empty name and 4095 bytes of data.
    bytes.extend([0, 0x80, 0x20]);
    bytes.extend([0; 4096]);
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let other = parse(
        &host,
        &wat(include_str!("cases/empty.wat")),
        Limits::default(),
    )
    .unwrap();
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
    let empty = parse(
        &host,
        &wat(include_str!("cases/empty.wat")),
        Limits::default(),
    )
    .unwrap();
    let source = wat(include_str!("cases/indexed_producer.wat"));
    let typed: Vec<_> = (0..N)
        .map(|_| parse(&host, &source, Limits::default()).unwrap())
        .collect();
    let modules: Vec<_> = std::iter::repeat_n(&empty, N).chain(&typed).collect();
    let import = wat(include_str!("cases/indexed_import.wat"));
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
    let last = copy.instance(last.unwrap().index()).unwrap();
    let instance =
        run(copy.instantiate(&consumer, |s, _, name| s.grant_export(last, name))).unwrap();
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
            let mut params = String::new();
            for bit in (0..8).rev() {
                params.push_str(if i & (1 << bit) == 0 { " i32" } else { " i64" });
            }
            let source = format!(include_str!("cases/distinct_type.wat.in"), params);
            parse(&host, &wat(&source), Limits::default()).unwrap()
        })
        .collect();
    let imports = parse(
        &host,
        &wat(include_str!("cases/missing_import.wat")),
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
    let image = |source: &str| parse(&host, &wat(source), Limits::default()).unwrap();
    let producer = image(include_str!("cases/producer.wat"));
    let consumer = image(include_str!("cases/consumer.wat"));
    let wrong = image(include_str!("cases/wrong_field.wat"));
    let mut store = Store::new(&host, Policy::default());
    let first = run(store.instantiate(&producer, |_, _, _| None)).unwrap();
    assert_eq!(
        run(store.instantiate(&wrong, |s, _, name| s.grant_export(first, name))),
        Err(Error::Unlinkable)
    );
    run(store.instantiate(&consumer, |s, _, name| s.grant_export(first, name))).unwrap();
    run(store.instantiate(&producer, |s, _, name| s.grant_export(first, name))).unwrap();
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
    let provider = copy.instance(first.index()).unwrap();
    assert_eq!(
        run(copy.instantiate(&wrong, |s, _, name| s.grant_export(provider, name))),
        Err(Error::Unlinkable)
    );
    run(copy.instantiate(&consumer, |s, _, name| s.grant_export(provider, name))).unwrap();
    assert_eq!(
        run(store.instantiate(&wrong, |s, _, name| s.grant_export(first, name))),
        Err(Error::Unlinkable)
    );
    run(store.instantiate(&consumer, |s, _, name| s.grant_export(first, name))).unwrap();
    assert_eq!(copy.spent(), store.spent());
}

/// The final instance needs no scratch even for arbitrarily long import names.
#[test]
fn sole_instance_at_saved_limit() {
    let host = Local::default();
    let field = "λ".repeat(2_048);
    let bytes = wat(&format!(
        include_str!("cases/sole_instance_at_saved_limit.wat.in"),
        field = field
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    check_grants_at_limit(&host, &[&module], &field, 1);
}

/// Separately parsed copies have distinct image identities even when bytes match.
#[test]
fn unique_images_at_saved_limit() {
    let host = Local::default();
    let field = "λ".repeat(2_048);
    let bytes = wat(&format!(
        include_str!("cases/sole_instance_at_saved_limit.wat.in"),
        field = field
    ));
    let first = parse(&host, &bytes, Limits::default()).unwrap();
    let second = parse(&host, &bytes, Limits::default()).unwrap();
    let tail = parse(
        &host,
        &wat(include_str!("cases/unique_images_at_saved_limit.wat")),
        Limits::default(),
    )
    .unwrap();
    check_grants_at_limit(&host, &[&first, &second, &tail], &field, 2);
}

/// A unique image can pay once for ruling out reuse of all its names.
#[test]
fn unique_imports_before_many_instances() {
    const COUNT: usize = 128;
    let host = Local::default();
    // One name exceeds a cache row but is shorter than the instance suffix.
    let field = "λ".repeat(48);
    let imports = format!(include_str!("cases/import_app.wat.in"), field = field).repeat(COUNT);
    let bytes = wat(&format!(
        include_str!("cases/unique_imports_before_many_instances.wat.in"),
        imports = imports
    ));
    let first = parse(&host, &bytes, Limits::default()).unwrap();
    let empty = parse(
        &host,
        &wat(include_str!("cases/empty.wat")),
        Limits::default(),
    )
    .unwrap();
    let tail = parse(
        &host,
        &wat(include_str!("cases/unique_images_at_saved_limit.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut modules = vec![&first];
    modules.extend([&empty; COUNT]);
    modules.push(&tail);
    let mut store = Store::new(&host, Policy::permissive());
    for module in &modules {
        run(store.instantiate(module, |s, _, _| s.grant_host(7))).unwrap();
    }
    let (saved, stream) = snapshot(&store);
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(saved.memory));
    // Image and UTF-8 passes plus linear instance work. A separate suffix
    // search per host binding would exceed this allowance.
    policy.set(
        Resource::VerifyWork,
        Limit::Finite(2 * bytes.len() + 32 * COUNT),
    );
    let mut calls = 0;
    let copy = run(Store::restore(
        &host,
        policy,
        &saved,
        &modules,
        &mut Reader(&stream.0),
        |owner, ns, name, key| {
            assert_eq!(
                (owner.index(), ns, name, key),
                (0, "app", field.as_str(), 7)
            );
            calls += 1;
            Some(key)
        },
    ))
    .unwrap();
    assert_eq!(calls, COUNT);
    assert_eq!(copy.live(), saved.memory);
    assert_eq!(copy.spent(), saved.fuel);
    assert_eq!(
        copy.snapshot(&mut Reader(&stream.0)).unwrap().bytes,
        saved.bytes
    );
}

/// Short aliases can trade bounded verification work for scratch space.
#[test]
fn short_aliases_at_saved_limit() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/short_aliases_at_saved_limit.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    // The final allocation makes the saved balance larger than any
    // replacement peak during registration of the earlier instances.
    let tail = parse(
        &host,
        &wat(include_str!("cases/unique_images_at_saved_limit.wat")),
        Limits::default(),
    )
    .unwrap();
    check_grants_at_limit(&host, &[&module, &module, &module, &tail], "λ", 3);
}

// A denial discards the entire restore. Retry must reauthorize every binding.
fn check_grants_at_limit(
    host: &Local,
    modules: &[&willclimb::Module<Local>],
    field: &str,
    bindings: usize,
) {
    let create = |policy| {
        let mut store = Store::new(host, policy);
        for module in modules {
            run(store.instantiate(module, |s, _, _| s.grant_host(7))).unwrap();
        }
        snapshot(&store)
    };
    let live = create(Policy::permissive()).0.memory;
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(live));
    let (saved, stream) = create(policy);
    for allow in [false, true] {
        let mut granted = 0;
        let result = run(Store::restore(
            host,
            Policy::permissive(),
            &saved,
            modules,
            &mut Reader(&stream.0),
            |owner, ns, name, key| {
                assert_eq!((owner.index(), ns, name, key), (granted, "app", field, 7));
                granted += 1;
                (allow || granted < bindings).then_some(key)
            },
        ));
        if allow {
            let copy = result.unwrap();
            assert_eq!(copy.spent(), saved.fuel);
            assert_eq!(copy.live(), live);
            assert_eq!(copy.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
        } else {
            assert_eq!(
                result.err(),
                Some(SnapshotError::Runtime(Error::Unlinkable))
            );
        }
        assert_eq!(granted, bindings);
    }
}

/// Initial directory, record and stack constructors must not revive a stopped restore.
#[test]
fn stopped_store_construction() {
    let host = Local::default();
    let module = parse(&host, &wat(SOURCE), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let (saved, stream) = snapshot(&store);
    let modules = [&module];
    for staged in [false, true] {
        for buffer in [1, 2, 4] {
            let mut reader = Reader(&stream.0);
            let policy = Policy::default();
            let authorize = |_: Instance, _: &str, _: &str, _: u32| -> Option<u32> {
                panic!("stopped restore requested a grant")
            };
            host.faults().next = Some(Damage::CancelBuffer(buffer));
            let error = if staged {
                let import = willclimb::StoreImport::new(&host, policy, &saved).unwrap();
                run(import.finish(&modules, &mut reader, authorize)).err()
            } else {
                run(Store::restore(
                    &host,
                    policy,
                    &saved,
                    &modules,
                    &mut reader,
                    authorize,
                ))
                .err()
            };
            assert_eq!(error, Some(SnapshotError::Runtime(Error::Cancelled)));
            // Only the stream header precedes storage construction.
            assert_eq!(reader.0.len(), stream.0.len() - 1);
            assert!(host.faults().next.is_none());
        }
    }
    let mut reader = Reader(&stream.0);
    let restored = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut reader,
        |_, _, _, key| Some(key),
    ))
    .unwrap();
    assert_eq!(
        (restored.live(), restored.spent()),
        (store.live(), store.spent())
    );
}

/// A stop in the restore name cache must precede even the first fresh grant.
#[test]
fn stopped_import_cache() {
    use jillclimb_wasm_host::AppendStop;
    use std::sync::Arc;
    const FIRST_NAME: usize = 17;

    let host = Local::default();
    let bytes = wat(SOURCE);
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let modules = [&module, &module];
    let mut store = Store::new(&host, Policy::default());
    for m in modules {
        run(store.instantiate(m, |s, _, _| s.grant_host(1))).unwrap();
    }
    let (saved, stream) = snapshot(&store);
    // The first name follows the initial stack, address and type slots.
    for stop in [Some(AppendStop::Vacancy), Some(AppendStop::Write), None] {
        if let Some(stop) = stop {
            host.faults().resume_read = Some(Arc::clone(&host.cancelled));
            host.faults().cancel_append = Some((FIRST_NAME, stop, Arc::clone(&host.cancelled)));
        }
        let mut calls = 0;
        let result = run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &modules,
            &mut Reader(&stream.0),
            |_, _, _, key| {
                calls += 1;
                Some(key)
            },
        ));
        if stop.is_some() {
            assert!(host.faults().cancel_append.is_none());
            host.faults().resume_read = None;
            host.cancelled.store(false, SeqCst);
            assert!(matches!(
                result,
                Err(SnapshotError::Runtime(Error::Cancelled))
            ));
            assert_eq!(calls, 0);
        } else {
            let restored = result.unwrap();
            assert_eq!(calls, modules.len());
            assert_eq!(
                (restored.live(), restored.spent()),
                (store.live(), store.spent())
            );
        }
    }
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
            include_str!("cases/shared_import_names.wat.in"),
            tag = tag,
            namespace = namespace,
            field = field
        ))
    });
    let [a, b] = sources
        .each_ref()
        .map(|bytes| parse(&host, bytes, Limits::default()).unwrap());
    let modules: Vec<_> = [&a, &b].into_iter().cycle().take(N).collect();
    let mut store = Store::new(&host, Policy::permissive());
    for (i, module) in modules.iter().enumerate() {
        run(store.instantiate(module, |s, ns, _| {
            if ns == "y" && i < 2 {
                s.grant_host_alias(willclimb::FuncAddr(0), 7)
            } else {
                s.grant_host(7)
            }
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

/// Dropping an unpolled entry does not retire the store or reserve an instance.
#[test]
fn unused_admission() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/empty.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut policy = Policy::default();
    policy.set(Resource::Modules, Limit::Finite(1));
    let mut store = Store::new(&host, policy);
    let (before, stream) = snapshot(&store);
    drop(
        store
            .admit(&module)
            .unwrap()
            .begin_instantiate(|_, _, _| None),
    );
    assert_eq!(store.snapshot(&mut Reader(&stream.0)).unwrap(), before);
    let permit = store.admit(&module).unwrap();
    assert!(matches!(
        run(permit.begin_instantiate(|_, _, _| None)),
        Ok(willclimb::Step::Instance(_))
    ));
    assert!(matches!(
        store.admit(&module),
        Err(Error::Limit(Resource::Modules))
    ));
}

/// A rejected import publishes neither its image edge nor its new type groups.
/// Another module can reuse the rolled-back rows before a successful retry.
#[test]
fn rejected_import_then_reuse() {
    let host = Local::default();
    let root = parse(
        &host,
        &wat(include_str!("cases/empty.wat")),
        Limits::default(),
    )
    .unwrap();
    let import = wat(include_str!("cases/rejected_import_then_reuse.wat"));
    let consumer = parse(&host, &import, Limits::default()).unwrap();
    let source = wat(include_str!("cases/indexed_producer.wat"));
    let producer = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&root, |_, _, _| None)).unwrap();
    assert_eq!(
        run(store.instantiate(&consumer, |_, _, _| None)),
        Err(Error::Unlinkable)
    );
    let first = run(store.instantiate(&producer, |_, _, _| None)).unwrap();
    let instance =
        run(store.instantiate(&consumer, |s, _, name| s.grant_export(first, name))).unwrap();
    let (saved, stream) = snapshot(&store);
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&root, &producer, &consumer],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let instance = copy.instance(instance.index()).unwrap();
    assert_eq!(
        call(&mut copy, instance, "read", &[]).unwrap(),
        [Value::I32(42)]
    );
}

/// A single definition must fit one Rust allocation even when its byte
/// count fits usize. Impossible imports still fail to link as imports.
#[test]
fn individual_layout_admission() {
    let host = Local::default();
    let pages = (isize::MAX as usize) / willclimb::module::PAGE_BYTES + 1;
    let elements = (isize::MAX as usize) / size_of::<Value>() + 1;
    let memory = parse(
        &host,
        &wat(&format!(
            include_str!("cases/individual_layout_admission.wat.in"),
            pages = pages
        )),
        Limits::default(),
    )
    .unwrap();
    let table = parse(
        &host,
        &wat(&format!(
            include_str!("cases/individual_layout_admission_2.wat.in"),
            elements = elements
        )),
        Limits::default(),
    )
    .unwrap();
    let imported = parse(
        &host,
        &wat(&format!(
            include_str!("cases/individual_layout_admission_3.wat.in"),
            pages = pages
        )),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let (saved, stream) = snapshot(&store);
    for module in [&memory, &table] {
        assert!(matches!(store.admit(module), Err(Error::Overflow)));
        assert_eq!(store.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
    }
    assert_eq!(
        run(store.instantiate(&imported, |_, _, _| None)),
        Err(Error::Unlinkable)
    );
}

/// The signed allocation bound applies per buffer, not to aggregate credit.
#[test]
fn split_layout_admission() {
    let host = Local::default();
    let pages = (isize::MAX as usize) / willclimb::module::PAGE_BYTES;
    let module = parse(
        &host,
        &wat(&format!(
            include_str!("cases/split_layout_admission.wat.in"),
            pages = pages
        )),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let _entry = store.admit(&module).unwrap();
}

/// An absent store-local alias is a link failure, even if earlier imports
/// have already staged host functions. No provisional instance may escape.
#[test]
fn absent_imports_roll_back_before_retry() {
    use willclimb::{FuncAddr, GlobalAddr, MemoryAddr, TableAddr, TagId};

    let host = Local::default();
    let source = parse(&host, &wat(SOURCE), Limits::default()).unwrap();
    let alias = parse(&host, &wat(ALIAS), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let a = run(store.instantiate(&source, |s, _, _| s.grant_host(1))).unwrap();
    call(&mut store, a, "seed", &[]).unwrap();
    for bad in ["effect", "tag", "mem", "tab", "g"] {
        let failure = run(store.instantiate(&alias, |s, _, name| {
            if name == bad && name == "effect" {
                s.grant_host_alias(willclimb::FuncAddr(usize::MAX), 2)
            } else if name == bad {
                s.grant_export(a, "absent")
            } else if name == "effect" {
                s.grant_host(2)
            } else {
                s.grant_export(a, name)
            }
        }));
        assert_eq!(failure, Err(Error::Unlinkable));
        assert_eq!(store.sources().unwrap().len(), 1);
    }
    let (checkpoint, stream) = snapshot(&store);
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &[&source],
        &mut Reader(&stream.0),
        |_, _, _, key| (key == 1).then_some(key),
    ))
    .unwrap();
    for s in [&mut store, &mut copy] {
        let a = s.instance(a.index()).unwrap();
        let b = run(s.instantiate(&alias, |s, _, name| s.grant_export(a, name))).unwrap();
        assert_eq!(b.index(), 1);
        assert_eq!(call(s, b, "read", &[]).unwrap()[0], Value::I32(2));
    }
    assert_eq!(store.spent(), copy.spent());
    assert_eq!(store.live(), copy.live());

    // Saved bindings are raw. Check each address space at the decoder.
    let (checkpoint, mut stream) = snapshot(&store);
    for invalid in [
        Extern::Func(FuncAddr(usize::MAX)),
        Extern::Tag(TagId(usize::MAX)),
        Extern::Memory(MemoryAddr(1)),
        Extern::Table(TableAddr(usize::MAX)),
        Extern::Global(GlobalAddr(usize::MAX)),
    ] {
        let index = stream
            .0
            .iter()
            .position(|r| {
                matches!(r,
                    Saved::Binding(Binding::Store(addr))
                    if core::mem::discriminant(addr) == core::mem::discriminant(&invalid)
                )
            })
            .unwrap();
        let prior = core::mem::replace(
            &mut stream.0[index],
            Saved::Binding(Binding::Store(invalid)),
        );
        let restored = run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&source, &alias],
            &mut Reader(&stream.0),
            |_, _, _, key| (key == 1).then_some(key),
        ));
        assert_eq!(restored.err(), Some(SnapshotError::Identity));
        stream.0[index] = prior;
    }
}

/// Refused or omitted cells and exception rows must leave no dangling
/// payloads or charges that differ on the next append after restore.
#[test]
fn interrupted_exception() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/interrupted_exception.wat")),
        Limits::default(),
    )
    .unwrap();
    let args = [Value::I32(3), Value::I32(5)];
    for successes in 0..=args.len() {
        let mut store = Store::new(&host, Policy::default());
        let a = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let tag = store.tag_entry(a, "tag").unwrap();
        let first = run(store.exception(tag, &args)).unwrap();
        host.faults().refuse_after = Some(successes);
        assert_eq!(run(store.exception(tag, &args)), Err(Error::Allocation));
        host.faults().skip_after = Some(successes);
        assert_eq!(run(store.exception(tag, &args)), Err(Error::InvalidState));
        let (checkpoint, stream) = snapshot(&store);
        let mut copy = run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
        .unwrap();
        let restored = copy.restored_exception(first.id()).unwrap();
        for (live, handle) in [(&mut store, first), (&mut copy, restored)] {
            assert_eq!(
                live.exception_payload(handle)
                    .unwrap()
                    .1
                    .iter()
                    .collect::<Vec<_>>(),
                args
            );
            let tag = live
                .tag_entry(live.instance(a.index()).unwrap(), "tag")
                .unwrap();
            assert_eq!(
                run(live.exception(tag, &args)).unwrap().id(),
                willclimb::ExceptionId(1)
            );
        }
        assert_eq!(store.live(), copy.live());
        assert_eq!(store.spent(), copy.spent());
    }
}

/// A host cannot redirect a checked write into the next global.
#[test]
fn redirected_global_set() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/redirected_global_set.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let a = store.global_entry(i, "a").unwrap();
    let x = store.global_entry(i, "x").unwrap();
    let fuel = store.spent();
    let memory = store.live();
    for target in [a, x] {
        host.faults().next = Some(Damage::OmitFirst);
        assert_eq!(
            run(store.global_set(target, Value::I32(42))),
            Err(Error::InvalidState)
        );
    }
    // A stop published by the writable view must leave the global unchanged.
    host.faults().cancel_write = Some((3, std::sync::Arc::clone(&host.cancelled)));
    let stopped = run(store.global_set(a, Value::I32(42)));
    host.cancelled.store(false, SeqCst);
    assert_eq!(
        (stopped, store.global(a)),
        (Err(Error::Cancelled), Ok(Value::I32(1)))
    );
    assert_eq!(store.spent(), fuel + 3);
    assert_eq!(store.live(), memory);
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    let mut restored = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let i = restored.instance(i.index()).unwrap();
    let a = restored.global_entry(i, "a").unwrap();
    let b = restored.global_entry(i, "b").unwrap();
    let x = restored.global_entry(i, "x").unwrap();
    assert_eq!(restored.global(x), Ok(Value::I32(0)));
    assert_eq!(restored.global(b), Ok(Value::I64(2)));
    assert_eq!(restored.global(a), Ok(Value::I32(1)));
    run(restored.global_set(a, Value::I32(42))).unwrap();
    assert_eq!(restored.global(a), Ok(Value::I32(42)));
}

/// Neither host setter nor growth may consume a value checked on a different table.
#[test]
fn redirected_table_operation() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/redirected_table_operation.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let a = store.table_entry(i, "a").unwrap();
    let value = Value::Ref(willclimb::HostRef::external(7));
    let x = store.table_entry(i, "x").unwrap();
    let memory = store.live();
    let fuel = store.spent();
    for target in [x, a] {
        host.faults().next = Some(Damage::OmitFirst);
        assert_eq!(
            run(store.table_set(target, 0, value)),
            Err(Error::InvalidState)
        );
        host.faults().next = Some(Damage::OmitFirst);
        assert_eq!(
            run(store.table_grow(target, 1, value)),
            Err(Error::InvalidState)
        );
    }
    assert_eq!(store.live(), memory);
    assert_eq!(store.spent(), fuel + 4);
    // A cancellation during the final payload borrow spends the attempted
    // operation but must leave the saved slot null.
    host.faults().cancel_write = Some((1, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(run(store.table_set(a, 0, value)), Err(Error::Cancelled));
    host.cancelled.store(false, SeqCst);
    assert_eq!((store.spent(), store.live()), (fuel + 5, memory));
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    let mut restored = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let i = restored.instance(i.index()).unwrap();
    let a = restored.table_entry(i, "a").unwrap();
    let b = restored.table_entry(i, "b").unwrap();
    let x = restored.table_entry(i, "x").unwrap();
    for target in [x, a, b] {
        assert_eq!(restored.table_type(target).unwrap().2, 1);
        assert_eq!(
            restored.table_get(target, 0),
            Ok(Value::Ref(willclimb::HostRef::NULL))
        );
    }
    run(restored.table_set(a, 0, value)).unwrap();
    assert_eq!(restored.table_get(a, 0), Ok(value));
}

/// A shifted table directory cannot redirect a validated guest write across reference types.
#[test]
fn redirected_guest_table_set() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/redirected_guest_table_set.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let value = Value::Ref(willclimb::HostRef::external(7));
    call(&mut store, i, "write", &[value]).unwrap();
    let (saved, stream) = snapshot(&store);
    let memory = store.live();
    // The table directory is longer than any execution stack here.
    // Read a prefix but write a suffix of the same length.
    host.faults().shift_on_length = Some(5);
    assert_eq!(
        call(&mut store, i, "write", &[value]),
        Err(Error::InvalidState)
    );
    // Reject the short directory before the host can lend a shifted suffix.
    assert_eq!(host.faults().shift_on_length.take(), Some(5));
    assert_eq!(store.live(), memory);
    assert!(store.spent() > saved.fuel);
    // Guest execution retires on a broken host. Restart from the last good checkpoint.
    assert_eq!(
        store.snapshot(&mut Stream::default()),
        Err(Error::InvalidState.into())
    );
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let replacement = Value::Ref(willclimb::HostRef::external(8));
    let i = copy.instance(i.index()).unwrap();
    call(&mut copy, i, "write", &[replacement]).unwrap();
    let x = copy.table_entry(i, "x").unwrap();
    let b = copy.table_entry(i, "b").unwrap();
    assert_eq!(copy.table_get(x, 0), Ok(replacement));
    assert_eq!(
        copy.table_get(b, 0),
        Ok(Value::Ref(willclimb::HostRef::NULL))
    );
}

/// Reading a table cannot request writable storage for its directory or values.
#[test]
fn guest_table_reads_use_shared_views() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/guest_table_reads_use_shared_views.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let t = store.table_entry(i, "t").unwrap();
    let reference = Value::Ref(willclimb::HostRef::external(42));
    run(store.table_set(t, 0, reference)).unwrap();
    for (name, value, extent) in [
        ("get", reference, 7),
        ("get", reference, 5),
        ("size", Value::I32(7), 5),
    ] {
        assert_eq!(call(&mut store, i, name, &[]).unwrap(), [value]);
        host.faults().hide_last = Some(extent);
        let result = call(&mut store, i, name, &[]);
        let unused = host.faults().hide_last.take();
        let captured = store.snapshot(&mut Stream::default()).err();
        assert_eq!(
            (result, unused, captured),
            (Ok(vec![value]), Some(extent), None)
        );
    }
}

/// Scalar, lane and atomic loads cannot request writable memory or its directory.
#[test]
fn guest_memory_reads_use_shared_views() {
    let host = Local::default();
    let bytes = wat(include_str!(
        "cases/guest_memory_reads_use_shared_views.wat"
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    for name in ["word", "lane", "atomic"] {
        for extent in [65_536, 5] {
            let value = Value::I32(42);
            assert_eq!(call(&mut store, i, name, &[]).unwrap(), [value]);
            host.faults().hide_last = Some(extent);
            let result = call(&mut store, i, name, &[]);
            let unused = host.faults().hide_last.take();
            let captured = store.snapshot(&mut Stream::default()).err();
            assert_eq!(
                (result, unused, captured),
                (Ok(vec![value]), Some(extent), None)
            );
        }
    }
}

/// A shorter directory must not substitute another memory on a host read.
#[test]
fn shortened_memory_directory() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/shortened_memory_directory.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let x = store.memory_entry(i, "x").unwrap();
    let before = (store.spent(), store.live());
    assert!(store.memory(x).unwrap().is_empty());
    host.faults().suffix_read = Some(2);
    let result = store.memory(x).map(<[u8]>::len);
    assert!(host.faults().suffix_read.take().is_none());
    assert_eq!(result, Err(Error::InvalidState));
    assert!(store.memory(x).unwrap().is_empty());
    assert_eq!((store.spent(), store.live()), before);
}

/// A host write refuses shifted memory and byte views without retiring the store.
#[test]
fn redirected_memory_borrow() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/redirected_memory_borrow.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let x = store.memory_entry(i, "x").unwrap();
    let y = store.memory_entry(i, "y").unwrap();
    let (fuel, live) = (store.spent(), store.live());
    let len = store.memory_mut(x).unwrap().len();
    for extent in [2, len] {
        host.faults().shift_on_length = Some(extent);
        assert!(matches!(store.memory_mut(x), Err(Error::InvalidState)));
        // A short view of either extent prevents even the mutable loan.
        assert_eq!(host.faults().shift_on_length.take(), Some(extent));
        // Cancellation by either the directory or the payload supplier
        // must prevent a writable view escaping to the embedder.
        host.faults().cancel_write = Some((extent, std::sync::Arc::clone(&host.cancelled)));
        assert!(matches!(store.memory_mut(x), Err(Error::Cancelled)));
        host.cancelled.store(false, SeqCst);
    }
    // Cancellation during the directory probe cannot exchange the memories.
    host.faults().cancel_read = Some((2, 0, std::sync::Arc::clone(&host.cancelled)));
    host.faults().next = Some(Damage::SwapFirst);
    assert!(matches!(store.memory_mut(x), Err(Error::Cancelled)));
    assert!(host.faults().next.take().is_some());
    host.cancelled.store(false, SeqCst);
    store.memory_mut(x).unwrap()[0] = 42;
    assert_eq!(store.memory_mut(y).unwrap()[0], 0);
    assert_eq!((store.spent(), store.live()), (fuel, live));
}

/// A destructive reservation or failed append cannot retarget a published exception.
/// Retire the damaged store and recover through the previous checkpoint.
#[test]
fn erased_exception_prefix() {
    check_erased_exception(|faults| faults.clear_prefix = Some(0));
    for index in 0..=1 {
        check_erased_exception(|faults| faults.erase_after = Some(index));
    }
}

fn check_erased_exception(arm: impl FnOnce(&mut jillclimb_wasm_host::Faults)) {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/check_erased_exception.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let tag = store.tag_entry(instance, "tag").unwrap();
    let original = [Value::I32(7)];
    let later = [Value::I32(88)];
    let first = run(store.exception(tag, &original)).unwrap();
    let (saved, stream) = snapshot(&store);
    arm(&mut host.faults());
    assert_eq!(run(store.exception(tag, &later)), Err(Error::InvalidState));
    assert!(host.faults().clear_prefix.is_none());
    assert!(host.faults().erase_after.is_none());
    assert!(store.live() > saved.memory);
    assert_eq!(run(store.exception(tag, &later)), Err(Error::InvalidState));
    assert_eq!(store.exception_payload(first), Err(Error::InvalidState));
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let tag = copy
        .tag_entry(copy.instance(instance.index()).unwrap(), "tag")
        .unwrap();
    let next = run(copy.exception(tag, &later)).unwrap();
    assert_eq!(
        copy.exception_payload(copy.restored_exception(first.id()).unwrap())
            .unwrap()
            .1
            .iter()
            .collect::<Vec<_>>(),
        original
    );
    assert_eq!(
        copy.exception_payload(next)
            .unwrap()
            .1
            .iter()
            .collect::<Vec<_>>(),
        later
    );
}

/// Compaction over a local must not silently turn a one-result function
/// into a successful call returning an empty slice.
#[test]
fn result_compaction_preserves_arity() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/result_compaction_preserves_arity.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    assert_eq!(
        call(&mut store, instance, "f", &[]).unwrap(),
        [Value::I32(42)]
    );
    let memory = store.live();
    host.faults().next = Some(Damage::ExtraDrop);
    assert_eq!(
        call(&mut store, instance, "f", &[]).unwrap(),
        [Value::I32(42)]
    );
    assert_eq!(host.faults().next.take(), Some(Damage::ExtraDrop));
    assert_eq!(store.live(), memory);
    snapshot(&store);
}

/// An unwritable suffix must never be published as a successful grow.
/// A valid retry, including after restore, remains writable by the guest.
#[test]
fn short_atomic_write_view() {
    const PAGE: usize = 65536;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/short_atomic_write_view.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let memory = store.memory_entry(instance, "m").unwrap();
    store.memory_mut(memory).unwrap()[0] = 42;
    let live = store.live();
    let epoch = store.memory_epoch(memory).unwrap();
    // Refusal at the module ceiling reads host policy but never allocates.
    let before = store.spent();
    host.faults().next = Some(Damage::CancelLimits);
    let result = run(store.memory_grow(memory, 2));
    host.cancelled.store(false, SeqCst);
    assert_eq!(result, Err(Error::Cancelled));
    assert_eq!((store.spent(), store.live()), (before + 1, live));
    assert_eq!(store.memory_epoch(memory).unwrap(), epoch);
    // Neither in-place nor replacement refusal may mask cancellation. Only
    // the operation and original prefix were charged. Both remain retryable.
    for replacement in [false, true] {
        let before = store.spent();
        host.faults().reject_reserve = Some((replacement, std::sync::Arc::clone(&host.cancelled)));
        let result = run(store.memory_grow(memory, 1));
        host.cancelled
            .store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(result, Err(Error::Cancelled));
        assert_eq!((store.spent(), store.live()), (before + PAGE + 1, live));
        assert_eq!(store.memory_epoch(memory).unwrap(), epoch);
    }
    let fuel = store.spent();
    host.faults().hide_last = Some(2 * PAGE);
    assert_eq!(run(store.memory_grow(memory, 1)), Err(Error::InvalidState));
    assert_eq!(store.memory_epoch(memory).unwrap(), epoch);
    assert_eq!((store.spent(), store.live()), (fuel + 2 * PAGE + 1, live));
    let (saved, stream) = snapshot(&store);
    let copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    for mut s in [store, copy] {
        let memory = s
            .memory_entry(s.instance(instance.index()).unwrap(), "m")
            .unwrap();
        assert_eq!(s.memory(memory).unwrap().len(), PAGE);
        assert_eq!(
            run(s.memory_grow(memory, 1)),
            Ok(willclimb::Growth::Previous(1))
        );
        let instance = s.instance(instance.index()).unwrap();
        call(&mut s, instance, "set", &[]).unwrap();
        let bytes = s.memory(memory).unwrap();
        assert_eq!((bytes[0], bytes[2 * PAGE - 1]), (42, 7));
    }
}

/// A destructive growth refusal retires the store before an empty memory
/// can be exported under the live charge of the original page.
#[test]
fn erased_growth_prefix() {
    lost_prefix(true);
}

/// Successful reservation must not mask loss by refilling a published cell.
#[test]
fn reservation_erases_growth_prefix() {
    lost_prefix(false);
}

fn lost_prefix(refused: bool) {
    const PAGE: usize = 65536;
    let host = Local {
        capacity_bytes: if refused { PAGE } else { 2 * PAGE },
        ..Local::default()
    };
    let module = parse(
        &host,
        &wat(include_str!("cases/lost_prefix.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let memory = store.memory_entry(instance, "m").unwrap();
    store.memory_mut(memory).unwrap()[PAGE - 1] = 42;
    let (saved, stream) = snapshot(&store);
    let fuel = store.spent();
    if refused {
        host.faults().clear_prefix = Some(0);
    } else {
        host.faults().next = Some(Damage::LoseLast);
    }
    assert_eq!(run(store.memory_grow(memory, 1)), Err(Error::InvalidState));
    assert_eq!(
        (store.spent(), store.live()),
        (fuel + 2 * PAGE + 1, saved.memory)
    );
    assert_eq!(
        store.snapshot(&mut Stream::default()),
        Err(Error::InvalidState.into())
    );
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let memory = copy
        .memory_entry(copy.instance(instance.index()).unwrap(), "m")
        .unwrap();
    if !refused {
        assert_eq!(
            run(copy.memory_grow(memory, 1)),
            Ok(willclimb::Growth::Previous(1))
        );
    }
    assert_eq!(copy.memory_mut(memory).unwrap()[PAGE - 1], 42);
}

/// Failed instantiation must not let another module reuse a published
/// instance or export if the host truncates past the rejected suffix.
#[test]
fn destructive_link_rollback() {
    let host = Local::default();
    let original = parse(
        &host,
        &wat(include_str!("cases/destructive_link_rollback.wat")),
        Limits::default(),
    )
    .unwrap();
    let missing = parse(
        &host,
        &wat(include_str!("cases/destructive_link_rollback_2.wat")),
        Limits::default(),
    )
    .unwrap();
    for bad_global in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&original, |_, _, _| None)).unwrap();
        let address = store.global_entry(instance, "g").unwrap();
        let (checkpoint, stream) = snapshot(&store);
        host.faults().next = Some(Damage::ExtraDrop);
        let failure = if bad_global {
            run(store.new_global(&original, Value::I64(9))).unwrap_err()
        } else {
            run(store.instantiate(&missing, |_, _, _| None)).unwrap_err()
        };
        assert!(host.faults().next.is_none());
        assert_eq!(failure, Error::InvalidState);
        assert_eq!(store.global(address), Err(Error::InvalidState));
        assert_eq!(
            run(store.new_global(&original, Value::I32(8))),
            Err(Error::InvalidState)
        );
        let mut copy = run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&original],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
        .unwrap();
        let next = run(copy.new_global(&original, Value::I32(8))).unwrap();
        let i = copy.instance(instance.index()).unwrap();
        let address = copy.global_entry(i, "g").unwrap();
        assert_eq!(copy.global(address), Ok(Value::I32(7)));
        assert_eq!(copy.global(next), Ok(Value::I32(8)));
    }
}

/// A shortened host view must not yield a checkpoint for an incomplete block.
#[test]
fn short_read_extent() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/short_read_extent.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let memory = store.memory_entry(instance, "m").unwrap();
    let table = store.table_entry(instance, "t").unwrap();
    store.memory_mut(memory).unwrap()[65_535] = 42;
    let spent = store.spent();
    let live = store.live();
    for len in [65_536, 13] {
        host.faults().shift_on_length = Some(len);
        let result = store.snapshot(&mut Stream::default());
        let read = if len == 13 {
            store.table_get(table, 0).map(|_| ())
        } else {
            store.memory(memory).map(|_| ())
        };
        host.faults().shift_on_length = None;
        assert_eq!(result, Err(Error::InvalidState.into()));
        assert_eq!(read, Err(Error::InvalidState));
    }
    let (saved, stream) = snapshot(&store);
    let copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(copy.spent(), spent);
    assert_eq!(copy.live(), live);
    let memory = copy
        .memory_entry(copy.instance(instance.index()).unwrap(), "m")
        .unwrap();
    assert_eq!(copy.memory(memory).unwrap()[65_535], 42);
    let i = copy.instance(instance.index()).unwrap();
    let table = copy.table_entry(i, "t").unwrap();
    assert_eq!(
        copy.table_get(table, 12),
        Ok(Value::Ref(willclimb::HostRef::NULL))
    );
}

/// A host may reorder opaque entries while preserving their count. Neither
/// guest conversion nor snapshot may rebind the earlier external reference.
#[test]
fn moved_wrappers_cannot_rebind_externrefs() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "cases/moved_wrappers_cannot_rebind_externrefs.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    call(&mut store, i, "save", &[]).unwrap();
    let reference = |n| willclimb::HostRef::i31(willclimb::I31::from_i32(n));
    let first = run(store.wrap_extern(reference(-1))).unwrap();
    run(store.wrap_extern(reference(0))).unwrap();
    let (saved, stream) = snapshot(&store);
    let charges = (store.live(), store.spent());

    host.faults().next = Some(Damage::SwapPrefix);
    run(store.wrap_extern(reference(1))).unwrap();
    assert!(host.faults().next.is_none());
    let load = store.internal_extern(first);
    let again = run(store.wrap_extern(reference(-1)));
    let checkpoint = store.snapshot(&mut Stream::default());
    assert_eq!(call(&mut store, i, "load", &[]), Err(Error::InvalidState));
    assert_eq!(load, Err(Error::InvalidState));
    assert_eq!(again, Err(Error::InvalidState));
    assert_eq!(checkpoint, Err(Error::InvalidState.into()));

    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!((copy.live(), copy.spent()), charges);
    run(copy.wrap_extern(reference(1))).unwrap();
    assert_eq!(copy.internal_extern(first), Err(Error::Argument));
    let rebound = run(copy.wrap_extern(reference(-1))).unwrap();
    assert_eq!(rebound.raw(), first.raw());
    assert_eq!(copy.internal_extern(rebound), Ok(reference(-1)));
    let i = copy.instance(0).unwrap();
    assert_eq!(call(&mut copy, i, "load", &[]).unwrap(), [Value::I32(-1)]);
}

/// A failed append must not acquire the next wrapper's address, even
/// when the host returns that row only after publishing its replacement.
#[test]
fn rejected_wrapper_cannot_replace_an_issued_externref() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "cases/rejected_wrapper_cannot_replace_an_issued_externref.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let r = |n| willclimb::HostRef::i31(willclimb::I31::from_i32(n));
    let first = run(store.wrap_extern(r(0))).unwrap();
    // Put a displaced live cell back even if the host then cancels.
    host.faults().next = Some(Damage::ReversePair);
    host.faults().cancel_append = Some((
        0,
        jillclimb_wasm_host::AppendStop::Write,
        std::sync::Arc::clone(&host.cancelled),
    ));
    assert_eq!(run(store.wrap_extern(r(-1))), Err(Error::Cancelled));
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(store.internal_extern(first), Ok(r(0)));
    host.faults().next = Some(Damage::ReversePair);
    host.faults().cancel_write = Some((2, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(run(store.wrap_extern(r(-1))), Err(Error::Cancelled));
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(store.internal_extern(first), Ok(r(0)));
    host.faults().next = Some(Damage::ReversePair);
    let second = run(store.wrap_extern(r(1))).unwrap();
    assert_eq!(store.internal_extern(first), Ok(r(0)));
    assert_eq!(store.internal_extern(second), Ok(r(1)));
    // Cancellation while lending a fresh slot also leaves the address vacant.
    host.faults().cancel_write = Some((3, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(run(store.wrap_extern(r(-1))), Err(Error::Cancelled));
    assert!(host.cancelled.swap(false, SeqCst));
    host.faults().short_once = Some(3);
    host.faults().stale_third = true;
    host.faults().late_replay = true;
    assert_eq!(run(store.wrap_extern(r(99))), Err(Error::InvalidState));
    assert!(!host.faults().stale_third);
    let issued = run(store.wrap_extern(r(2))).unwrap();
    call(&mut store, i, "save", &[]).unwrap();
    assert_eq!(call(&mut store, i, "load", &[]).unwrap(), [Value::I32(2)]);
    let (saved, stream) = snapshot(&store);
    let charges = (store.live(), store.spent());
    run(store.wrap_extern(r(3))).unwrap();
    assert!(!host.faults().late_replay);
    assert_eq!(store.internal_extern(issued), Err(Error::InvalidState));
    assert_eq!(
        store.snapshot(&mut Stream::default()),
        Err(Error::InvalidState.into())
    );
    assert_eq!(call(&mut store, i, "load", &[]), Err(Error::InvalidState));

    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!((copy.live(), copy.spent()), charges);
    run(copy.wrap_extern(r(3))).unwrap();
    let i = copy.instance(0).unwrap();
    assert_eq!(call(&mut copy, i, "load", &[]).unwrap(), [Value::I32(2)]);
}

/// Restored external addresses still denote distinct equality references.
#[test]
fn wrapper_identity() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/wrapper_identity.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let reference = |n| willclimb::HostRef::i31(willclimb::I31::from_i32(n));
    // Equal payloads in I31(0) and Struct(0) are distinct keys.
    run(store.wrap_extern(reference(0))).unwrap();
    run(store.wrap_extern(reference(-1))).unwrap();
    call(&mut store, i, "save", &[]).unwrap();
    let (saved, stream) = snapshot(&store);
    let mut damaged = stream.0.clone();
    let last = Value::Ref(Reference::Eq(reference(23).raw()));
    let r = damaged
        .iter_mut()
        .find(|r| matches!(r, Saved::Value(v) if *v == last))
        .unwrap();
    *r = Saved::Value(Value::Ref(Reference::Eq(reference(0).raw())));
    assert!(matches!(
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module],
            &mut Reader(&damaged),
            |_, _, _, _| None
        )),
        Err(SnapshotError::Identity)
    ));
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!((copy.live(), copy.spent()), (store.live(), store.spent()));
    let i = copy.instance(0).unwrap();
    let g = copy.global(copy.global_entry(i, "g").unwrap()).unwrap();
    assert_eq!(call(&mut copy, i, "round", &[]).unwrap(), [g]);
}

// A codec cannot reuse settled wrapper scan fuel to claim extra memory growth.
#[test]
fn reject_unpaid_wrapper_scans() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/reject_unpaid_wrapper_scans.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let mut scans = 0;
    for ordinal in 0..6 {
        let n = willclimb::I31::from_i32(i32::try_from(ordinal).unwrap());
        run(store.wrap_extern(willclimb::HostRef::i31(n))).unwrap();
        scans += ordinal;
        let (saved, stream) = snapshot(&store);
        let restore = |rows: &[Saved]| {
            run(Store::restore(
                &host,
                Policy::default(),
                &saved,
                &[&module],
                &mut Reader(rows),
                |_, _, _, _| None,
            ))
        };
        if scans > 0 {
            let mut changed = stream.0.clone();
            let mem = changed
                .iter()
                .position(|r| matches!(r, Saved::Bytes(bytes) if bytes.is_empty()))
                .unwrap();
            changed[mem - 1] = Saved::Count(saved.fuel - scans + 1);
            assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
        }
        let copy = restore(&stream.0).unwrap();
        assert_eq!((copy.live(), copy.spent()), (store.live(), store.spent()));
    }
}

/// Fields and exception arguments already consumed their share of saved fuel.
#[test]
fn payload_initialization_cannot_pay_for_memory_growth_again() {
    const CELLS: usize = 256;
    let host = Local::default();
    let source = format!(
        include_str!("cases/payload_initialization_cannot_pay_for_memory_growth_again.wat.in"),
        CELLS = CELLS
    );
    let module = parse(&host, &wat(&source), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let entry = store.entry(instance, "make").unwrap();
    run(store.invoke(entry, &[])).unwrap();
    let tag = store.tag_entry(instance, "tag").unwrap();
    for _ in 0..CELLS {
        run(store.exception(tag, &[willclimb::HostValue::I32(7)])).unwrap();
    }
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    let restore = |rows: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module],
            &mut Reader(rows),
            |_, _, _, _| None,
        ))
    };
    let mut changed = stream.0.clone();
    let mem = changed
        .iter()
        .position(|r| matches!(r, Saved::Bytes(bytes) if bytes.is_empty()))
        .unwrap();
    changed[mem - 1] = Saved::Count(saved.fuel - 2 * CELLS + 1);
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    let copy = restore(&stream.0).unwrap();
    assert_eq!((copy.live(), copy.spent()), (store.live(), store.spent()));
}

/// Distinct wrappers restore under a saved cap covering only reference checks.
#[test]
fn ordered_wrapper_verification_work() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/empty.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    for values in [
        &[0, 1, 2][..],
        // The fifth interior repeats three marks of 64 after a group change.
        &[0, 26_752, 64, 128, 1, 2, 26_688],
        // Four interiors repeat every mark but have distinct addresses.
        &[0, 9_744_384, 1_624_064, 4_872_192, 3_248_128, 6_496_256],
        &[2, 1, 0],
        &[1, 0, 2],
        &[0, 2, 1],
        &[64, 0, 128],
        &[0, 128, 64],
        &[128, 0, 64],
        &[0, 192, 64, 128],
        &[192, 64, 0, 128],
        &[0, 6144, 2048, 4096],
        // All three ordinary marks agree. The last insert changes alignment.
        &[1, 79_873, 26_625, 53_249, 2],
        // The two distinct interior addresses share even the aligned marks.
        &[0, 4_872_192, 1_624_064, 3_248_128],
        // The unaligned endpoints leave the interior evidence aligned.
        &[1, 79_875, 26_624, 53_248, 79_872],
        // The offset of 128 and the group of 65 both match 64.
        &[0, 26_624, 128, 65, 50, 64],
    ] {
        let mut policy = Policy::default();
        policy.set(
            Resource::VerifyWork,
            Limit::Finite(bytes.len() + values.len()),
        );
        let mut store = Store::new(&host, policy);
        run(store.instantiate(&module, |_, _, _| None)).unwrap();
        for &n in values {
            run(store.wrap_extern(willclimb::HostRef::i31(willclimb::I31::from_i32(n)))).unwrap();
        }
        let (saved, stream) = snapshot(&store);
        let copy = run(Store::restore(
            &host,
            Policy::permissive(),
            &saved,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
        .unwrap();
        assert_eq!(copy.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
    }
}

/// Ambiguous wrappers use verification credit without changing serialized order.
#[test]
fn wrapper_verification_work() {
    const COUNT: usize = 65;
    // One ambiguous address needs a single scan up to that key.
    // Sparse ambiguities pay for one replay and their individual scans.
    // Dense collisions use a sort of the prefix and one suffix check.
    const PERIOD: usize = 64 * 32 * 13 * 61;
    const DENSE: usize = 32;
    for (index, second, work) in [
        (6, None, 7),
        (COUNT - 1, None, COUNT),
        (6, Some(7), 8 + 7 + 8),
        (6, Some(COUNT - 1), COUNT + 7 + COUNT),
        (
            6,
            Some(DENSE - 1),
            DENSE * (5 + 2) + 2 * (DENSE - 1) + COUNT - DENSE,
        ),
    ] {
        let host = Local::default();
        let bytes = wat(include_str!("cases/empty.wat"));
        let module = parse(&host, &bytes, Limits::default()).unwrap();
        let mut policy = Policy::default();
        policy.set(
            Resource::VerifyWork,
            Limit::Finite(work + COUNT + bytes.len()),
        );
        let mut store = Store::new(&host, policy);
        run(store.instantiate(&module, |_, _, _| None)).unwrap();
        // The first four interiors establish the marks. The next repeats
        // all four marks of 64 and needs the paid comparison pass.
        let mut keys: Vec<_> = [0, PERIOD + 128, 64, 128]
            .into_iter()
            .chain(1..COUNT - 4)
            .collect();
        keys.insert(index, PERIOD + 64);
        if let Some(i) = second {
            // The marks of 1 agree with those of PERIOD + 1.
            keys[i] = PERIOD + 1;
            if i == DENSE - 1 {
                // Every interior after the first four shares the marks of 64.
                keys[1] = DENSE * PERIOD;
                for (j, key) in keys[6..DENSE].iter_mut().enumerate() {
                    *key = 64 + (j + 1) * PERIOD;
                }
            }
        }
        for n in keys {
            let value = willclimb::I31::from_i32(i32::try_from(n).unwrap());
            run(store.wrap_extern(willclimb::HostRef::i31(value))).unwrap();
        }
        let (saved, stream) = snapshot(&store);
        let restore = |limit| {
            let mut policy = Policy::default();
            policy.set(Resource::VerifyWork, Limit::Finite(limit));
            policy.set(Resource::MemoryBytes, Limit::Finite(saved.memory));
            run(Store::restore(
                &host,
                policy,
                &saved,
                &[&module],
                &mut Reader(&stream.0),
                |_, _, _, _| None,
            ))
        };
        assert_eq!(
            restore(work - 1).err(),
            Some(SnapshotError::Runtime(Error::Limit(Resource::VerifyWork)))
        );
        // Source comparison and reference typing also draw on this balance.
        let total = work + COUNT + bytes.len();
        assert_eq!(
            restore(total - 1).err(),
            Some(SnapshotError::Runtime(Error::Limit(Resource::VerifyWork)))
        );
        if second.is_some() {
            // A writable host loan can still reorder the certified suffix.
            struct Exchange<'a>(&'a Local, Reader<'a>);
            impl willclimb::SnapshotReader for Exchange<'_> {
                fn read(&mut self) -> Result<Option<Record<'_>>, SnapshotError> {
                    if self.1.0.is_empty() {
                        self.0.faults().next = Some(Damage::SwapLast);
                    }
                    self.1.read()
                }
            }
            let changed = run(Store::restore(
                &host,
                Policy::permissive(),
                &saved,
                &[&module],
                &mut Exchange(&host, Reader(&stream.0)),
                |_, _, _, _| None,
            ));
            if second == Some(DENSE - 1) {
                assert_eq!(host.faults().next, None);
                assert_eq!(
                    changed.err(),
                    Some(SnapshotError::Runtime(Error::InvalidState))
                );
            } else {
                // A sparse proof never asks for the destructive loan.
                assert_eq!(host.faults().next.take(), Some(Damage::SwapLast));
                changed.unwrap().snapshot(&mut Reader(&stream.0)).unwrap();
            }
        }
        // Changing an ambiguous key to a true alias preserves its marks
        // and charge. Both comparison paths must still reject it.
        let mut forged = stream.0.clone();
        let value = |n| {
            Value::Ref(Reference::Eq(
                willclimb::HostRef::i31(willclimb::I31::from_i32(n)).raw(),
            ))
        };
        let row = forged
            .iter_mut()
            .find(|r| matches!(r, Saved::Value(v) if *v == value(i32::try_from(PERIOD + 64).unwrap())))
            .unwrap();
        *row = Saved::Value(value(64));
        assert_eq!(
            run(Store::restore(
                &host,
                Policy::permissive(),
                &saved,
                &[&module],
                &mut Reader(&forged),
                |_, _, _, _| None,
            ))
            .err(),
            Some(SnapshotError::Identity)
        );
        let copy = restore(total).unwrap();
        copy.snapshot(&mut Reader(&stream.0)).unwrap();
        assert_eq!((copy.live(), copy.spent()), (store.live(), store.spent()));
    }
}

/// A short view cannot omit an issued external reference from a snapshot or
/// allow a later append to reuse its address. Ordinary refusal is retryable.
#[test]
fn preserve_wrapped_addresses() {
    const COUNT: usize = 13;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/empty.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let reference =
        |n: usize| willclimb::HostRef::i31(willclimb::I31::from_i32(i32::try_from(n).unwrap()));
    for i in 1..COUNT {
        run(store.wrap_extern(reference(i))).unwrap();
    }
    let id = run(store.wrap_extern(reference(COUNT))).unwrap();
    let live = store.live();
    let spent = store.spent();
    host.faults().shift_on_length = Some(COUNT);
    let short = store.snapshot(&mut Stream::default());
    host.faults().shift_on_length = None;
    assert_eq!(short, Err(Error::InvalidState.into()));
    let (saved, stream) = snapshot(&store);
    let next = reference(COUNT + 1);
    host.faults().erase_after = Some(0);
    assert_eq!(run(store.wrap_extern(next)), Err(Error::InvalidState));
    assert_eq!(store.internal_extern(id), Err(Error::InvalidState));
    assert_eq!(run(store.wrap_extern(next)), Err(Error::InvalidState));
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(copy.spent(), spent);
    assert_eq!(copy.live(), live);
    host.faults().refuse_after = Some(0);
    assert_eq!(run(copy.wrap_extern(next)), Err(Error::Allocation));
    let other = run(copy.wrap_extern(next)).unwrap();
    assert_ne!(id.raw(), other.raw());
    assert_eq!(copy.internal_extern(id), Err(Error::Argument));
    let restored = run(copy.wrap_extern(reference(COUNT))).unwrap();
    assert_eq!(restored.raw(), id.raw());
    assert_eq!(copy.internal_extern(restored), Ok(reference(COUNT)));
    assert_eq!(copy.internal_extern(other), Ok(next));
}

/// A moved header cannot change the tag of a previously thrown exception,
/// even when both payload ranges are empty and identical.
#[test]
fn moved_exception_headers_cannot_rebind_tags() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "cases/moved_exception_headers_cannot_rebind_tags.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let a = store.tag_entry(i, "a").unwrap();
    let b = store.tag_entry(i, "b").unwrap();
    let first = run(store.exception(a, &[])).unwrap();
    let args = [first.value()];
    assert_eq!(
        call(&mut store, i, "which", &args).unwrap(),
        [Value::I32(0)]
    );
    run(store.exception(b, &[])).unwrap();
    host.faults().next = Some(Damage::SwapPrefix);
    run(store.exception(a, &[])).unwrap();
    assert!(host.faults().next.is_none());
    let tag = store.exception_payload(first).map(|(tag, _)| tag);
    let checkpoint = store.snapshot(&mut Stream::default());
    assert_eq!(
        call(&mut store, i, "which", &args),
        Err(Error::InvalidState)
    );
    assert_eq!(tag, Err(Error::InvalidState));
    assert_eq!(checkpoint, Err(Error::InvalidState.into()));
}

// Appending a longer throw cannot substitute its first argument for an
// earlier catch, even when the host swaps a live cell with an append slot.
#[test]
fn earlier_catch_survives_append() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/earlier_catch_survives_append.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let t = store.tag_entry(i, "t").unwrap();
    let u = store.tag_entry(i, "u").unwrap();
    let first = run(store.exception(t, &[Value::I32(7)])).unwrap();
    host.faults().next = Some(Damage::SwapPrefix);
    run(store.exception(u, &[Value::I32(99), Value::I32(21)])).unwrap();
    assert!(host.faults().next.is_none());
    let caught = call(&mut store, i, "catch", &[first.value()]).unwrap();
    let mut out = Stream::default();
    let saved = store.snapshot(&mut out).unwrap();
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&out.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!((copy.spent(), copy.live()), (store.spent(), store.live()));
    let restored = copy.restored_exception(first.id()).unwrap();
    let i = copy.instance(i.index()).unwrap();
    let after = call(&mut copy, i, "catch", &[restored.value()]).unwrap();
    assert_eq!((caught, after), (vec![Value::I32(7)], vec![Value::I32(7)]));
}

/// A second append can overwrite the first field without shortening
/// the payload. Snapshot restore must still see the admitted types.
#[test]
fn appends_cannot_change_admitted_payloads() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "cases/appends_cannot_change_admitted_payloads.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let tag = store.tag_entry(instance, "t").unwrap();
    let args = [Value::I32(7), Value::I64(-3)];
    host.faults().next = Some(Damage::ReversePair);
    let ticket = run(store.exception(tag, &args)).unwrap();
    assert!(host.faults().next.is_none());
    let mut out = Stream::default();
    let saved = store.snapshot(&mut out).unwrap();
    let copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&out.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(
        store
            .exception_payload(ticket)
            .unwrap()
            .1
            .iter()
            .collect::<Vec<_>>(),
        args
    );
    assert_eq!((copy.spent(), copy.live()), (store.spent(), store.live()));
    let restored = copy.restored_exception(ticket.id()).unwrap();
    assert_eq!(
        copy.exception_payload(restored)
            .unwrap()
            .1
            .iter()
            .collect::<Vec<_>>(),
        args
    );
}

/// Snapshotting a short exception view cannot lose issued IDs.
#[test]
fn short_exception_view() {
    const COUNT: i32 = 13;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/short_exception_view.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let tag = store.tag_entry(instance, "t").unwrap();
    let payload = |i| [Value::I32(i), Value::I32(i)];
    for i in 1..COUNT {
        run(store.exception(tag, &payload(i))).unwrap();
    }
    let id = run(store.exception(tag, &payload(COUNT))).unwrap();
    host.faults().shift_on_length = Some(usize::try_from(COUNT).unwrap());
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream);
    host.faults().shift_on_length = None;

    assert_eq!(saved, Err(Error::InvalidState.into()));
    let (saved, stream) = snapshot(&store);
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(copy.live(), store.live());
    assert_eq!(copy.spent(), store.spent());
    let tag = copy
        .tag_entry(copy.instance(instance.index()).unwrap(), "t")
        .unwrap();
    let next = run(copy.exception(tag, &payload(COUNT + 1))).unwrap();
    assert_ne!(id.id(), next.id());
    assert_eq!(copy.restored_exception(next.id()), Err(Error::Argument));
    assert_eq!(copy.exception_payload(id), Err(Error::Argument));
    let id = copy.restored_exception(id.id()).unwrap();
    assert_eq!(
        copy.exception_payload(id)
            .unwrap()
            .1
            .iter()
            .collect::<Vec<_>>(),
        payload(COUNT)
    );
}

/// Issued struct references survive snapshot before another guest allocation.
#[test]
fn short_object_view() {
    const COUNT: usize = 13;
    let host = Local::default();
    let bytes = wat(include_str!("cases/short_object_view.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let new = store.entry(i, "new").unwrap();
    let read = store.entry(i, "read").unwrap();
    let old = [Value::I32(7)];
    let replacement = [Value::I32(88)];
    for _ in 1..COUNT {
        run(store.invoke(new, &old)).unwrap();
    }
    let id = run(store.invoke(new, &old)).unwrap().get(0).unwrap();
    let mut stream = Stream::default();
    host.faults().shift_on_length = Some(COUNT);
    let saved = store.snapshot(&mut stream);
    host.faults().shift_on_length = None;

    assert_eq!(saved, Err(Error::InvalidState.into()));
    let (saved, stream) = snapshot(&store);
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(copy.live(), store.live());
    assert_eq!(copy.spent(), store.spent());
    assert_eq!(run(copy.invoke(read, &[id])), Err(Error::Argument));
    let i = copy.instance(i.index()).unwrap();
    let new = copy.entry(i, "new").unwrap();
    let read = copy.entry(i, "read").unwrap();
    assert_eq!(run(copy.invoke(read, &[id])), Err(Error::Argument));
    let saved = copy.global(copy.global_entry(i, "last").unwrap()).unwrap();
    assert_eq!(
        id.map_ref(willclimb::HostRef::raw),
        saved.map_ref(willclimb::HostRef::raw)
    );
    let next = run(copy.invoke(new, &replacement)).unwrap().get(0).unwrap();
    assert_ne!(next, saved);
    assert!(run(copy.invoke(read, &[saved])).unwrap().iter().eq(old));
    assert!(
        run(copy.invoke(read, &[next]))
            .unwrap()
            .iter()
            .eq(replacement)
    );
}

/// A short payload view cannot overlap the last exception.
#[test]
fn short_payload_view() {
    const COUNT: i32 = 13;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/short_exception_view.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let tag = store.tag_entry(instance, "t").unwrap();
    let payload = |i| [Value::I32(i), Value::I32(i)];
    for i in 1..COUNT {
        run(store.exception(tag, &payload(i))).unwrap();
    }
    let id = run(store.exception(tag, &payload(COUNT))).unwrap();
    host.faults().shift_on_length = Some(2 * usize::try_from(COUNT).unwrap());
    let failure = run(store.exception(tag, &payload(COUNT + 1)));
    host.faults().shift_on_length = None;

    assert_eq!(failure, Err(Error::InvalidState));
    // The room and span reads see the complete prefix. Neither the cell
    // append nor the header append may select a shorter rollback point.
    let count = usize::try_from(COUNT).unwrap();
    // A short view after either write must discard only the unissued suffix.
    for (extent, skip) in [
        (2 * count, 2),
        (count, 2),
        (2 * count + 1, 0),
        (count + 1, 0),
    ] {
        host.faults().short_read = Some((extent, skip));
        let failure = run(store.exception(tag, &payload(COUNT + 1)));
        assert_eq!(host.faults().short_read.take(), None);
        assert_eq!(failure, Err(Error::InvalidState));
        assert_eq!(
            store
                .exception_payload(id)
                .unwrap()
                .1
                .iter()
                .collect::<Vec<_>>(),
            payload(COUNT)
        );
    }
    let next = run(store.exception(tag, &payload(COUNT + 1))).unwrap();
    assert_eq!(
        store
            .exception_payload(id)
            .unwrap()
            .1
            .iter()
            .collect::<Vec<_>>(),
        payload(COUNT)
    );
    assert_eq!(
        store
            .exception_payload(next)
            .unwrap()
            .1
            .iter()
            .collect::<Vec<_>>(),
        payload(COUNT + 1)
    );
}

/// Import matching and memory.size use the admitted extent. Only reads
/// of the bytes need a fresh, full-length borrow from the host.
#[test]
fn size_without_borrow() {
    const PAGE: usize = 65_536;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/size_without_borrow.wat")),
        Limits::default(),
    )
    .unwrap();
    let client = parse(
        &host,
        &wat(include_str!("cases/size_without_borrow_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let memory = store.memory_entry(i, "m").unwrap();
    host.faults().shift_on_length = Some(PAGE);
    let import = run(store.instantiate(&client, |s, _, _| s.grant_export(i, "m")));
    let pages = call(&mut store, i, "pages", &[]);
    let read = store.memory(memory).map(|_| ());
    assert_eq!(host.faults().shift_on_length.take(), Some(PAGE));
    import.unwrap();
    assert_eq!(pages, Ok(vec![Value::I32(1)]));
    assert_eq!(read, Err(Error::InvalidState));
    assert_eq!(store.memory(memory).unwrap().len(), PAGE);
}

/// Reject an incomplete writable block at allocation, even without an
/// active segment to initialize. A fresh store can still use the module.
#[test]
fn short_initial_block() {
    const PAGE: usize = 65_536;
    const SLOTS: usize = 13;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/short_read_extent.wat")),
        Limits::default(),
    )
    .unwrap();
    for size in [PAGE, SLOTS] {
        let mut store = Store::new(&host, Policy::default());
        host.faults().hide_last = Some(size);
        let result = run(store.instantiate(&module, |_, _, _| None));
        let hidden = host.faults().hide_last.take();
        assert_eq!(result, Err(Error::InvalidState));
        assert_eq!(hidden, None);
        assert_eq!(
            run(store.instantiate(&module, |_, _, _| None)),
            Err(Error::InvalidState)
        );
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let memory = store.memory_entry(i, "m").unwrap();
        let table = store.table_entry(i, "t").unwrap();
        assert_eq!(store.memory_mut(memory).unwrap().len(), PAGE);
        assert_eq!(store.table_type(table).unwrap().2, SLOTS);
    }
}

/// Hiding one instance cannot make its global address available for reuse.
#[test]
fn snapshot_preserves_published_instances() {
    const COUNT: usize = 13;
    let host = Local::default();
    let bytes = wat(include_str!(
        "cases/snapshot_preserves_published_instances.wat"
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    for _ in 0..COUNT {
        run(store.instantiate(&module, |_, _, _| None)).unwrap();
    }
    let last = store.instance(COUNT - 1).unwrap();

    let mut stream = Stream::default();
    host.faults().shift_on_length = Some(COUNT);
    let sources = store.sources().map(|rows| rows.len());
    let short = store.snapshot(&mut stream);
    host.faults().shift_on_length = None;
    assert_eq!(sources, Err(Error::InvalidState));
    assert_eq!(short, Err(Error::InvalidState.into()));
    assert!(stream.0.is_empty());
    // The registry loan can clear a pending stop or raise its own.
    // Neither may expose borrowed executable bytes.
    let flag = &host.cancelled;
    host.faults().resume_read = Some(std::sync::Arc::clone(flag));
    flag.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(store.sources().err(), Some(Error::Cancelled));
    assert!(flag.swap(false, std::sync::atomic::Ordering::SeqCst));
    host.faults().cancel_read = Some((COUNT, 0, std::sync::Arc::clone(flag)));
    assert_eq!(store.sources().err(), Some(Error::Cancelled));
    assert!(flag.swap(false, std::sync::atomic::Ordering::SeqCst));
    host.faults().resume_read = None;
    assert_eq!(store.sources().unwrap().len(), COUNT);
    let (saved, stream) = snapshot(&store);
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module; COUNT],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(store.live(), copy.live());
    assert_eq!(store.spent(), copy.spent());
    assert_eq!(
        run(copy.instantiate(&module, |_, _, _| None))
            .unwrap()
            .index(),
        COUNT
    );
    let i = copy.instance(last.index()).unwrap();
    let global = copy.global_entry(i, "g").unwrap();
    assert_eq!(copy.global(global), Ok(Value::I32(91)));
}

/// A short host view during linking cannot alias another instance's segments.
#[test]
fn independent_segment_drops() {
    const COUNT: usize = 13;
    let host = Local::default();
    let source = format!(
        include_str!("cases/independent_segment_drops.wat.in"),
        include_str!("cases/empty_segments.wat").repeat(COUNT - 1)
    );
    let first = parse(&host, &wat(&source), Limits::default()).unwrap();
    let second = parse(
        &host,
        &wat(include_str!("cases/independent_segment_drops.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let a = run(store.instantiate(&first, |_, _, _| None)).unwrap();
    host.faults().shift_on_length = Some(COUNT);
    let b = run(store.instantiate(&second, |s, _, _| {
        host.faults().shift_on_length = None;
        s.grant_host(1)
    }))
    .unwrap();
    call(&mut store, b, "drop", &[]).unwrap();
    let expected = [Value::I32(i32::from(b'A'))];
    assert_eq!(call(&mut store, a, "use", &[]).unwrap(), expected);
    let (saved, stream) = snapshot(&store);
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&first, &second],
        &mut Reader(&stream.0),
        |_, _, _, service| Some(service),
    ))
    .unwrap();
    assert_eq!(copy.spent(), store.spent());
    assert_eq!(copy.live(), store.live());
    let a = copy.instance(a.index()).unwrap();
    let b = copy.instance(b.index()).unwrap();
    call(&mut copy, b, "drop", &[]).unwrap();
    assert_eq!(call(&mut copy, a, "use", &[]).unwrap(), expected);
}

/// A short host view must never erase an instance or bypass its quota.
#[test]
fn preserve_instance_numbers() {
    const COUNT: usize = 13;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/empty.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut policy = Policy::default();
    policy.set(Resource::Modules, Limit::Finite(COUNT));
    let mut store = Store::new(&host, policy);
    for _ in 0..COUNT {
        run(store.instantiate(&module, |_, _, _| None)).unwrap();
    }
    let (before, stream) = snapshot(&store);
    host.faults().shift_on_length = Some(COUNT);
    assert!(matches!(store.sources(), Err(Error::InvalidState)));
    let saved = store.snapshot(&mut Stream::default());
    let admission = store.admit(&module);
    host.faults().shift_on_length = None;
    let entry = admission.and_then(|permit| run(permit.begin_instantiate(|_, _, _| None)));
    assert_eq!(entry, Err(Error::Limit(Resource::Modules)));
    assert_eq!(saved, Err(Error::InvalidState.into()));
    assert_eq!(store.snapshot(&mut Reader(&stream.0)).unwrap(), before);
}

/// Reading a snapshot can change the next host borrow. Keep the admitted
/// image through identity validation, import authorization and installation.
#[test]
fn changed_image_before_registration() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/changed_image_before_registration.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |s, _, _| s.grant_host(7))).unwrap();
    let (saved, stream) = snapshot(&store);
    for before in [true, false] {
        if before {
            host.faults().shift_on_length = Some(bytes.len());
        }
        let mut calls = 0;
        let result = run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module],
            &mut ShortImage(Reader(&stream.0), &host),
            |_, _, _, key| {
                calls += 1;
                Some(key)
            },
        ));
        host.faults().shift_on_length = None;
        if before {
            assert_eq!(calls, 0);
            assert_eq!(
                result.err(),
                Some(SnapshotError::Runtime(Error::InvalidState))
            );
        } else {
            let copy = result.unwrap();
            assert_eq!(calls, 1);
            assert_eq!(copy.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
        }
    }
}

/// A short view during lookahead cannot disguise another use of the same module.
#[test]
fn repeated_image_during_short_borrow() {
    let host = Local::default();
    let field = "λ".repeat(2_048);
    let bytes = wat(&format!(
        include_str!("cases/sole_instance_at_saved_limit.wat.in"),
        field = field
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let modules = [&module, &module];
    for m in modules {
        run(store.instantiate(m, |s, _, _| s.grant_host(7))).unwrap();
    }
    let (saved, stream) = snapshot(&store);
    let mut policy = Policy::default();
    policy.set(Resource::MemoryBytes, Limit::Finite(saved.memory));
    let mut calls = 0;
    let result = run(Store::restore(
        &host,
        policy,
        &saved,
        &modules,
        &mut ShortImage(Reader(&stream.0), &host),
        |_, _, _, key| {
            calls += 1;
            Some(key)
        },
    ));
    host.faults().shift_on_length = None;
    assert_eq!(calls, 0);
    assert_eq!(
        result.err(),
        Some(SnapshotError::Runtime(Error::Limit(Resource::MemoryBytes)))
    );
}

/// A shortened section cannot silently remove a validated export.
#[test]
fn changed_index_before_admission() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/changed_index_before_admission.wat"));
    let growing = parse(&host, &bytes, Limits::default()).unwrap();
    let layout = willclimb::module::Layout::from_view(growing.metadata().unwrap().view());
    let exact = willclimb::module::parse_sized(&host, &bytes, Limits::default(), &layout).unwrap();
    for (module, extent) in [
        (&exact, layout.exports),
        (&growing, layout.exports.next_power_of_two()),
    ] {
        let mut store = Store::new(&host, Policy::default());
        let before = (store.live(), store.spent());
        host.faults().shift_on_length = Some(extent);
        let changed = run(store.instantiate(module, |_, _, _| None));
        host.faults().shift_on_length = None;
        assert_eq!(changed, Err(Error::InvalidState));
        // In the growing case, hiding just the first cell leaves enough
        // room for three exports, but shifts them all by one position.
        host.faults().suffix_read = Some(extent);
        assert_eq!(
            run(store.instantiate(module, |_, _, _| None)),
            Err(Error::InvalidState)
        );
        assert!(host.faults().suffix_read.is_none());
        assert_eq!((store.live(), store.spent()), before);
        let instance = run(store.instantiate(module, |_, _, _| None)).unwrap();
        call(&mut store, instance, "c", &[]).unwrap();
    }
}

/// Cancellation while binding a new host global cannot grant its entry.
#[test]
fn cancelled_global_binding() {
    const ADDRESSES: usize = 7;
    let host = Local::default();
    let bytes = wat(&format!(
        include_str!("cases/cancelled_global_binding.wat.in"),
        include_str!("cases/empty_function.wat").repeat(ADDRESSES - 1),
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let globals = parse(
        &host,
        &wat(include_str!("cases/cancelled_global_binding.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (saved, stream) = snapshot(&store);
    host.faults().cancel_write = Some((ADDRESSES, std::sync::Arc::clone(&host.cancelled)));
    let result = run(store.new_global(&globals, Value::I32(9)));
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(result, Err(Error::Cancelled));
    assert!(store.spent() > saved.fuel);
    assert_eq!(store.instance(1), Err(Error::InvalidState));
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!((copy.spent(), copy.live()), (saved.fuel, saved.memory));
    let g = run(copy.new_global(&globals, Value::I32(9))).unwrap();
    assert_eq!(copy.global(g), Ok(Value::I32(9)));
}

/// Global registration must use the same global section as admission.
#[test]
fn global_shape_cannot_change() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/global_shape_cannot_change.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    host.faults().short_once = Some(module.metadata().unwrap().view().globals.len());
    let changed = run(store.new_global(&module, Value::I32(2)));
    host.faults().short_once = None;
    assert_eq!(changed, Err(Error::InvalidState));
    assert_eq!((store.live(), store.spent()), (0, 0));
    assert_eq!(
        run(store.new_global(&module, Value::I32(2))),
        Err(Error::Argument)
    );
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    snapshot(&store);
}

/// A short function view cannot make rejection erase an earlier callable.
#[test]
fn rejected_import_keeps_last_function() {
    const FUNCTIONS: usize = 7;
    fn link<'s>(s: &'s Store<'_, Local>, _: &str, name: &str) -> willclimb::ImportResolution<'s> {
        s.grant_host((name == "ok").then_some(1)?)
    }
    let host = Local::default();
    let source = format!(
        include_str!("cases/link.wat.in"),
        include_str!("cases/empty_function.wat").repeat(FUNCTIONS - 1)
    );
    let module = parse(&host, &wat(&source), Limits::default()).unwrap();
    let missing = parse(
        &host,
        &wat(include_str!("cases/link.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let before = (store.spent(), store.live());
    host.faults().short_once = Some(FUNCTIONS);
    let result = run(store.instantiate(&missing, link));
    assert_eq!(host.faults().short_once.take(), None);
    let after = (store.spent(), store.live());
    assert_eq!(call(&mut store, i, "last", &[]), Ok(vec![Value::I32(42)]));
    assert_eq!(result, Err(Error::InvalidState));
    assert_eq!(after, before);
    assert_eq!(
        run(store.instantiate(&missing, link)),
        Err(Error::Unlinkable)
    );
    let (saved, stream) = snapshot(&store);
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(call(&mut store, i, "last", &[]), Ok(vec![Value::I32(42)]));
    let i = copy.instance(i.index()).unwrap();
    assert_eq!(call(&mut copy, i, "last", &[]), Ok(vec![Value::I32(42)]));
}

/// Rolling back an unrelated link cannot break later signature matching.
#[test]
fn rejected_import_keeps_type_identity() {
    const TYPES: usize = 5;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "cases/rejected_import_keeps_type_identity.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let missing = parse(
        &host,
        &wat(include_str!("cases/destructive_link_rollback_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let import = parse(
        &host,
        &wat(include_str!(
            "cases/rejected_import_keeps_type_identity_2.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let before = (store.spent(), store.live());
    host.faults().short_once = Some(TYPES);
    let result = run(store.instantiate(&missing, |_, _, _| None));
    assert_eq!(host.faults().short_once.take(), None);
    let after = (store.spent(), store.live());
    let linked =
        run(store.instantiate(&import, |store, _, name| store.grant_export(i, name))).unwrap();
    assert_eq!(call(&mut store, linked, "g", &[]), Ok(vec![Value::I32(42)]));
    assert_eq!(result, Err(Error::InvalidState));
    assert_eq!(after, before);
}

/// A writable slot cannot substitute another memory with the same extent.
#[test]
fn exchanged_memories() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/exchanged_memories.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let x = store.memory_entry(i, "x").unwrap();
    let y = store.memory_entry(i, "y").unwrap();
    let (saved, stream) = snapshot(&store);
    host.faults().next = Some(Damage::SwapFirst);
    let grown = run(store.memory_grow(x, 1));
    assert_eq!(grown, Err(Error::InvalidState));
    assert_eq!(store.live(), saved.memory);
    assert_eq!(store.spent(), saved.fuel + 1);
    assert_eq!(store.memory_mut(y).err(), Some(Error::InvalidState));
    assert_eq!(
        store.snapshot(&mut Stream::default()),
        Err(Error::InvalidState.into())
    );
    let mut restored = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let i = restored.instance(i.index()).unwrap();
    let x = restored.memory_entry(i, "x").unwrap();
    let y = restored.memory_entry(i, "y").unwrap();
    restored.memory_mut(x).unwrap()[0] = 42;
    assert_eq!(restored.memory(y).unwrap()[0], 0);
}

/// A grant at another address cannot answer the original import.
#[test]
fn check_function_position_before_dispatch() {
    let host = Local::default();
    let source = include_str!("cases/check_function_position_before_dispatch.wat");
    let module = parse(&host, &wat(source), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |s, _, name| {
        host.faults().next = (name == "c").then_some(Damage::SwapPrefix);
        s.grant_host(if name == "b" { u32::MAX } else { 0 })
    }))
    .unwrap();
    assert!(host.faults().next.is_none());
    let addr = store.entry(instance, "a").unwrap();
    let before = (store.spent(), store.live());
    let step = run(store.begin_invoke(addr, &[]));
    assert!(matches!(step, Err(Error::InvalidState)), "{step:?}");
    assert_eq!((store.spent(), store.live()), before);
    assert_eq!(
        store.snapshot(&mut Stream::default()),
        Err(Error::InvalidState.into())
    );
    let c = store.entry(instance, "c").unwrap();
    assert_eq!(store.function_index(c), Ok(2));
}

/// Swapping equal-length tag rows must not admit another tag's payload.
#[test]
fn check_tag_position_before_admitting_payload() {
    let host = Local::default();
    let source = include_str!("cases/check_tag_position_before_admitting_payload.wat");
    let module = parse(&host, &wat(source), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |s, _, _| {
        host.faults().next = Some(Damage::SwapPrefix);
        s.grant_host(1)
    }))
    .unwrap();
    assert!(host.faults().next.is_none());
    let a = store.tag_entry(instance, "a").unwrap();
    let c = store.tag_entry(instance, "c").unwrap();
    let before = (store.spent(), store.live());
    let bad = run(store.exception(a, &[Value::I64(11)]));
    let (checkpoint, stream) = snapshot(&store);
    let restored = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, key| Some(key),
    ));
    assert_eq!(
        bad.err(),
        Some(Error::InvalidState),
        "restore {:?}",
        restored.err()
    );
    assert_eq!((store.spent(), store.live()), before);
    run(store.exception(c, &[Value::I32(12)])).unwrap();
    // The exact saved extent restores, rebuilding tag bindings from the image.
    let mut copy = restored.unwrap();
    let instance = copy.instance(instance.index()).unwrap();
    let a = copy.tag_entry(instance, "a").unwrap();
    run(copy.exception(a, &[Value::I32(13)])).unwrap();
}

/// A wrong source row must never relabel a revoked import for authorization.
#[test]
fn authorize_the_supplied_image() {
    let host = Local::default();
    let module = |name| {
        let text = format!(
            include_str!("cases/authorize_the_supplied_image.wat.in"),
            name = name
        );
        parse(&host, &wat(&text), Limits::default()).unwrap()
    };
    let first = module("deny");
    let second = module("open");
    let modules = [&first, &second, &first];
    let mut store = Store::new(&host, Policy::default());
    for m in modules {
        run(store.instantiate(m, |s, _, _| s.grant_host(1))).unwrap();
    }
    let (checkpoint, stream) = snapshot(&store);
    let mut seen = Vec::new();
    let result = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &modules,
        &mut Reader(&stream.0),
        |owner, _, name, key| {
            seen.push(name.to_owned());
            if owner.index() == 1 {
                // Append address three first. Corrupt the instance list,
                // not the new address row that precedes it.
                host.faults().next = Some(Damage::SwapSecondPrefix);
            }
            (owner.index() != 2 || name == "open").then_some(key)
        },
    ));
    assert!(host.faults().next.is_none());
    assert_eq!(result.err(), Some(Error::InvalidState.into()), "{seen:?}");
    assert_eq!(seen, ["deny", "open"]);
}

/// An equal index in another store cannot grant its export to a new import.
#[test]
fn reject_foreign_instance_during_link() {
    let host = Local::default();
    let module = |source| parse(&host, &wat(source), Limits::default()).unwrap();
    let public = module(include_str!(
        "cases/reject_foreign_instance_during_link.wat"
    ));
    let private = module(include_str!(
        "cases/reject_foreign_instance_during_link_2.wat"
    ));
    let consumer = module(include_str!(
        "cases/reject_foreign_instance_during_link_3.wat"
    ));
    let mut first = Store::new(&host, Policy::default());
    let mut second = Store::new(&host, Policy::default());
    let granted = run(first.instantiate(&public, |_, _, _| None)).unwrap();
    let own = run(second.instantiate(&private, |_, _, _| None)).unwrap();
    assert_eq!(granted.index(), own.index());
    let foreign = run(second.instantiate(&consumer, |s, _, name| s.grant_export(granted, name)));
    assert_eq!(
        foreign.map(|id| call(&mut second, id, "f", &[])),
        Err(Error::Argument)
    );
    // The peer address selects the unexported body returning 99 here.
    let address = first.export(granted, "f").unwrap().func().unwrap();
    let alias = run(second.instantiate(&consumer, |s, _, _| s.grant_host_alias(address, 1)));
    assert_eq!(alias, Err(Error::Unlinkable));
    assert_eq!(second.export_at(granted, 0), Err(Error::Argument));
    let linked =
        run(second.instantiate(&consumer, |s, _, name| s.grant_export(own, name))).unwrap();
    assert_eq!(
        call(&mut second, linked, "f", &[]).unwrap(),
        [Value::I32(2)]
    );
}

/// A saved grant must not expose another store's function at the same address.
#[test]
fn reject_cached_foreign_export() {
    let host = Local::default();
    let module = |source| parse(&host, &wat(source), Limits::default()).unwrap();
    let public = module(include_str!(
        "cases/reject_foreign_instance_during_link.wat"
    ));
    let private = module(include_str!("cases/reject_cached_foreign_export.wat"));
    let consumer = module(include_str!(
        "cases/reject_foreign_instance_during_link_3.wat"
    ));
    let mut a = Store::new(&host, Policy::default());
    let mut b = Store::new(&host, Policy::default());
    let provider = run(a.instantiate(&public, |_, _, _| None)).unwrap();
    let grant = a.grant_export(provider, "f").unwrap();
    run(b.instantiate(&private, |_, _, _| None)).unwrap();
    let linked = run(b.instantiate(&consumer, |_, _, _| Some(grant)));
    assert_eq!(
        linked.map(|id| call(&mut b, id, "f", &[])),
        Err(Error::Unlinkable)
    );
    let local = run(b.instantiate(&public, |_, _, _| None)).unwrap();
    let own = b.grant_export(local, "f").unwrap();
    let linked = run(b.instantiate(&consumer, |_, _, _| Some(own))).unwrap();
    assert_eq!(call(&mut b, linked, "f", &[]).unwrap(), [Value::I32(1)]);

    let (saved, rows) = snapshot(&a);
    let mut restored = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&public],
        &mut Reader(&rows.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(
        run(restored.instantiate(&consumer, |_, _, _| Some(grant))),
        Err(Error::Unlinkable)
    );
    let local = restored.instance(provider.index()).unwrap();
    let linked =
        run(restored.instantiate(&consumer, |s, _, name| s.grant_export(local, name))).unwrap();
    assert_eq!(
        call(&mut restored, linked, "f", &[]).unwrap(),
        [Value::I32(1)]
    );
}

/// A foreign export in any import position behaves like a denied import,
/// including rollback of earlier provisional host functions and charges.
#[test]
fn foreign_grant_accounting() {
    let host = Local::default();
    let source = parse(&host, &wat(SOURCE), Limits::default()).unwrap();
    let alias = parse(&host, &wat(ALIAS), Limits::default()).unwrap();
    let seed = || {
        let mut s = Store::new(&host, Policy::default());
        let provider = run(s.instantiate(&source, |s, _, _| s.grant_host(1))).unwrap();
        call(&mut s, provider, "seed", &[]).unwrap();
        (s, provider)
    };
    let compare = |left: &Store<'_, Local>, right: &Store<'_, Local>| {
        let (saved, stream) = snapshot(right);
        let mut records = Reader(&stream.0);
        assert_eq!(left.snapshot(&mut records).unwrap(), saved);
        assert!(records.0.is_empty());
    };
    let (mut left, a) = seed();
    let (mut right, b) = seed();
    for field in ["effect", "tag", "mem", "tab", "g"] {
        let grant = right.grant_export(b, field).unwrap();
        for (s, id, denied) in [(&mut left, a, Some(grant)), (&mut right, b, None)] {
            let result = run(s.instantiate(&alias, |s, _, name| {
                if name == field {
                    denied
                } else if name == "effect" {
                    s.grant_host(2)
                } else {
                    s.grant_export(id, name)
                }
            }));
            assert_eq!(result, Err(Error::Unlinkable));
        }
        compare(&left, &right);
    }
    for (s, id) in [(&mut left, a), (&mut right, b)] {
        let linked = run(s.instantiate(&alias, |s, _, name| s.grant_export(id, name))).unwrap();
        assert_eq!(call(s, linked, "read", &[]).unwrap()[0], Value::I32(2));
    }
    compare(&left, &right);
}

/// Even two instances of the same binary have different host grants.
#[test]
fn reject_reordered_instances() {
    let host = Local::default();
    let source = parse(&host, &wat(SOURCE), Limits::default()).unwrap();
    let consumer = parse(
        &host,
        &wat(include_str!("cases/reject_reordered_instances.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let mut create = || run(store.instantiate(&source, |s, _, _| s.grant_host(1))).unwrap();
    let first = create();
    let second = create();
    let private = store.global_entry(second, "g").unwrap();
    run(store.global_set(private, Value::I32(42))).unwrap();

    host.faults().next = Some(Damage::SwapPrefix);
    let result = run(store.instantiate(&consumer, |s, _, name| s.grant_export(first, name)));
    assert!(host.faults().next.is_none());
    let value = result.map(|id| {
        let addr = store.global_entry(id, "g").unwrap();
        store.global(addr)
    });
    assert_eq!(value, Err(Error::InvalidState));
    assert_eq!(store.export_at(first, 0), Err(Error::InvalidState));
    assert_eq!(
        store.export(second, "g"),
        Err(willclimb::ExportError::Runtime(Error::InvalidState))
    );
    assert!(matches!(store.sources(), Err(Error::InvalidState)));
    assert_eq!(
        store.snapshot(&mut Stream::default()),
        Err(Error::InvalidState.into())
    );
}

/// A shortened slice must not redirect an earlier exception to later cells.
#[test]
fn shifted_exception_read() {
    const COUNT: usize = 13;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/short_exception_view.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let tag = store.tag_entry(instance, "t").unwrap();
    let original = [Value::I32(7), Value::I32(8)];
    let first = run(store.exception(tag, &original)).unwrap();
    let extent = original.len() * COUNT;
    for _ in 1..COUNT {
        run(store.exception(tag, &[Value::I32(9); 2])).unwrap();
    }
    host.faults().suffix_read = Some(extent);
    assert_eq!(store.exception_payload(first), Err(Error::InvalidState));
    assert_eq!(
        store
            .exception_payload(first)
            .unwrap()
            .1
            .iter()
            .collect::<Vec<_>>(),
        original
    );
    host.faults().suffix_read = Some(extent);
    assert_eq!(
        store.snapshot(&mut Stream::default()).err(),
        Some(SnapshotError::Runtime(Error::InvalidState))
    );
    let (saved, stream) = snapshot(&store);
    let copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(copy.exception_payload(first), Err(Error::Argument));
    let restored = copy.restored_exception(first.id()).unwrap();
    assert_eq!(
        copy.exception_payload(restored)
            .unwrap()
            .1
            .iter()
            .collect::<Vec<_>>(),
        original
    );
    assert_eq!(copy.live(), store.live());
    assert_eq!(copy.spent(), store.spent());
}

/// An idle snapshot preserves the first object's field.
#[test]
fn shifted_object_snapshot() {
    const OBJECTS: usize = 13;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/shifted_object_snapshot.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    for _ in 1..OBJECTS {
        call(&mut store, instance, "seed", &[]).unwrap();
    }
    assert_eq!(
        call(&mut store, instance, "read", &[]).unwrap(),
        [Value::I32(7)]
    );
    host.faults().suffix_read = Some(2 * OBJECTS);
    assert_eq!(
        store.snapshot(&mut Stream::default()).err(),
        Some(SnapshotError::Runtime(Error::InvalidState))
    );
    let (saved, stream) = snapshot(&store);
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let instance = copy.instance(instance.index()).unwrap();
    assert_eq!(
        call(&mut copy, instance, "read", &[]).unwrap(),
        [Value::I32(7)]
    );
}

/// Equal element types and an unchanged slot address cannot authorize a sibling write.
#[test]
fn exchanged_tables() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/exchanged_tables.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let x = store.table_entry(i, "x").unwrap();
    let y = store.table_entry(i, "y").unwrap();
    let value = Value::Ref(willclimb::HostRef::external(7));
    let (saved, stream) = snapshot(&store);
    let live = store.live();
    host.faults().next = Some(Damage::SwapFirst);
    assert_eq!(run(store.table_set(x, 0, value)), Err(Error::InvalidState));
    assert_eq!(store.live(), live);
    assert_eq!(store.spent(), saved.fuel + 1);
    assert_eq!(store.table_get(y, 0), Err(Error::InvalidState));
    assert_eq!(
        store.snapshot(&mut Stream::default()),
        Err(Error::InvalidState.into())
    );
    let mut restored = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let i = restored.instance(i.index()).unwrap();
    let x = restored.table_entry(i, "x").unwrap();
    let y = restored.table_entry(i, "y").unwrap();
    run(restored.table_set(x, 0, value)).unwrap();
    assert_eq!(restored.table_get(x, 0), Ok(value));
    assert_eq!(
        restored.table_get(y, 0),
        Ok(Value::Ref(willclimb::HostRef::NULL))
    );
}

/// A shortened directory cannot issue an existing table address to a new instance.
#[test]
fn shortened_table_prefix() {
    const COUNT: usize = 13;
    let host = Local::default();
    let siblings = include_str!("cases/extern_table.wat").repeat(COUNT - 1);
    let bytes = wat(&format!(
        include_str!("cases/shortened_table_prefix.wat.in"),
        siblings = siblings
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let next = parse(
        &host,
        &wat(include_str!("cases/shortened_table_prefix.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let last = store.table_entry(i, "last").unwrap();
    let before = (store.spent(), store.live());
    host.faults().short_once = Some(COUNT);
    let result = run(store.instantiate(&next, |_, _, _| None));
    assert_eq!(host.faults().short_once.take(), None);
    if let Ok(j) = result {
        assert_ne!(store.table_entry(j, "new").unwrap(), last);
    }
    assert_eq!(result, Err(Error::InvalidState));
    assert_eq!((store.spent(), store.live()), before);
    let j = run(store.instantiate(&next, |_, _, _| None)).unwrap();
    let new = store.table_entry(j, "new").unwrap();
    run(store.table_set(new, 0, Value::Ref(willclimb::HostRef::external(7)))).unwrap();
    assert_eq!(
        store.table_get(last, 0),
        Ok(Value::Ref(willclimb::HostRef::NULL))
    );
}

/// A cached entry cannot select a private function at the same address.
#[test]
fn reject_foreign_call_entry() {
    let host = Local::default();
    let module = |source| parse(&host, &wat(source), Limits::default()).unwrap();
    let public = module(include_str!(
        "cases/reject_foreign_instance_during_link.wat"
    ));
    let private = module(include_str!("cases/reject_foreign_call_entry.wat"));
    let mut first = Store::new(&host, Policy::default());
    let mut second = Store::new(&host, Policy::default());
    let granted = run(first.instantiate(&public, |_, _, _| None)).unwrap();
    let own = run(second.instantiate(&private, |_, _, _| None)).unwrap();
    let f = first.entry(granted, "f").unwrap();
    assert_eq!(call(&mut second, own, "g", &[]).unwrap(), [Value::I32(3)]);
    let (before, stream) = snapshot(&second);
    assert_eq!(run(second.invoke(f, &[])), Err(Error::Argument));
    assert_eq!(run(second.begin_invoke(f, &[])), Err(Error::Argument));
    assert_eq!(second.values().unwrap().raw(), [Value::I32(3)]);
    assert_eq!(second.snapshot(&mut Reader(&stream.0)).unwrap(), before);
    assert_eq!(run(first.invoke(f, &[])).unwrap().raw(), [Value::I32(1)]);
    assert_eq!(call(&mut second, own, "g", &[]).unwrap(), [Value::I32(3)]);
}

/// Equal-length data segments cannot redirect `memory.init` and evade snapshot checks.
#[test]
fn reordered_data_segments() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/reordered_data_segments.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    host.faults().next = Some(Damage::SwapPrefix);
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    assert!(host.faults().next.is_none());
    let copy = store.entry(instance, "copy").unwrap();
    assert_eq!(
        store.snapshot(&mut Stream::default()),
        Err(Error::InvalidState.into())
    );
    assert_eq!(run(store.invoke(copy, &[])), Err(Error::InvalidState));
}

/// Reordered element segments cannot redirect an initialization or corrupt a checkpoint.
#[test]
fn reordered_element_segments() {
    let host = Local::default();
    let source = wat(include_str!("cases/reordered_element_segments.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    host.faults().next = Some(Damage::SwapPrefix);
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    assert!(host.faults().next.is_none());
    let init = store.entry(instance, "init").unwrap();
    assert_eq!(
        store.snapshot(&mut Stream::default()),
        Err(Error::InvalidState.into())
    );
    assert_eq!(run(store.invoke(init, &[])), Err(Error::InvalidState));
}

/// A codec cannot substitute a private function for a literal passive element.
#[test]
fn restored_literal_elements() {
    let host = Local::default();
    // The imported function index differs from its linked address.
    let provider = parse(
        &host,
        &wat(include_str!("cases/restored_literal_elements.wat")),
        Limits::default(),
    )
    .unwrap();
    for initializer in [
        include_str!("cases/indexed_functions.raw.wat"),
        include_str!("cases/literal_functions.raw.wat"),
        include_str!("cases/immutable_function.raw.wat"),
    ] {
        let source = wat(&format!(
            include_str!("cases/restored_literal_elements.wat.in"),
            initializer = initializer
        ));
        let module = parse(&host, &source, Limits::default()).unwrap();
        let mut store = Store::new(&host, Policy::default());
        let first_module = run(store.instantiate(&provider, |_, _, _| None)).unwrap();
        let instance =
            run(store.instantiate(&module, |s, _, name| s.grant_export(first_module, name)))
                .unwrap();
        let (saved, stream) = snapshot(&store);
        let restore = |records: &[Saved]| {
            run(Store::restore(
                &host,
                Policy::default(),
                &saved,
                &[&provider, &module],
                &mut Reader(records),
                |_, _, _, _| None,
            ))
        };
        let function = |r: &Saved| matches!(r, Saved::Value(Value::Ref(Reference::Func(_))));
        // The first function record belongs to the immutable global.
        let first = stream
            .0
            .iter()
            .enumerate()
            .filter(|(_, r)| function(r))
            .nth(1)
            .unwrap()
            .0;
        let last = stream.0.iter().rposition(function).unwrap();
        assert!(first < last);
        for slot in first..last {
            let mut changed = stream.0.clone();
            changed[slot] = changed[last].clone();
            assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
        }
        let mut copy = restore(&stream.0).unwrap();
        assert_eq!((copy.spent(), copy.live()), (store.spent(), store.live()));
        let restored = copy.instance(instance.index()).unwrap();
        assert_eq!(
            call(&mut copy, restored, "call", &[]).unwrap(),
            [Value::I32(7)]
        );
    }
}

/// A widened passive element still carries the original immediate on restore.
#[test]
fn restored_immediate_elements() {
    let host = Local::default();
    let source = wat(include_str!("cases/restored_immediate_elements.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    // The first instance may already have dropped its own segment.
    let prior = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    call(&mut store, prior, "drop", &[]).unwrap();
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (saved, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module, &module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    for i in 0..2 {
        let mut changed = stream.0.clone();
        let slot = changed
            .iter_mut()
            .filter(|r| matches!(r, Saved::Value(Value::Ref(Reference::Eq(EqRef::I31(_))))))
            .nth(i)
            .unwrap();
        *slot = Saved::Value(Value::Ref(Reference::Eq(EqRef::I31(
            willclimb::I31::from_i32(1),
        ))));
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!((copy.spent(), copy.live()), (store.spent(), store.live()));
    let i = copy.instance(instance.index()).unwrap();
    assert_eq!(call(&mut copy, i, "read", &[]).unwrap(), [Value::I32(0)]);
}

/// A passive element's registered wrapper must preserve the linked payload.
#[test]
fn restored_element_projections() {
    let host = Local::default();
    let source = wat(include_str!("cases/restored_element_projections.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (saved, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let first = stream
        .0
        .iter()
        .position(|r| matches!(r, Saved::Value(Value::Ref(Reference::InternalExtern(_)))))
        .unwrap();
    // Each replacement fits the declared hierarchy and names a valid wrapper.
    for (slot, other) in [(0, 1), (1, 0), (2, 0)] {
        let mut changed = stream.0.clone();
        changed[first + slot] = changed[first + other].clone();
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!(copy.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
    let i = copy.instance(instance.index()).unwrap();
    assert_eq!(call(&mut copy, i, "read", &[]).unwrap(), [Value::I32(7)]);
}

/// Restore the result of a compound initializer without replaying its allocation.
#[test]
fn restored_allocated_element() {
    let host = Local::default();
    let source = wat(include_str!("cases/restored_allocated_element.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (saved, stream) = snapshot(&store);
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(copy.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
    let j = copy.instance(i.index()).unwrap();
    assert_eq!(call(&mut copy, j, "read", &[]).unwrap(), [Value::I32(1)]);
}

/// Two well-typed element references cannot exchange their guest indices.
#[test]
fn reordered_element_cells() {
    // Arm after capacity admission, which may append vacant stack slots.
    struct SwapValues<'a>(Reader<'a>, Option<&'a Local>);

    impl willclimb::SnapshotReader for SwapValues<'_> {
        fn read(&mut self) -> Result<Option<Record<'_>>, SnapshotError> {
            let record = self.0.read()?;
            if let Some(Record::Value(_)) = record
                && let Some(host) = self.1.take()
            {
                host.faults().next = Some(Damage::SwapPrefix);
            }
            Ok(record)
        }
    }

    let host = Local::default();
    let source = wat(include_str!("cases/reordered_element_cells.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    assert_eq!(call(&mut store, i, "test", &[]).unwrap(), [Value::I32(1)]);
    assert_eq!(call(&mut store, i, "array", &[]).unwrap(), [Value::I32(0)]);
    let (saved, stream) = snapshot(&store);

    // Skip the address list so the fault swaps element cells.
    for entry in ["test", "array"] {
        let mut broken = Store::new(&host, Policy::default());
        host.faults().next = Some(Damage::SwapSecondPrefix);
        let j = run(broken.instantiate(&module, |_, _, _| None)).unwrap();
        assert!(host.faults().next.is_none());
        assert_eq!(
            broken.snapshot(&mut Stream::default()),
            Err(Error::InvalidState.into())
        );
        assert_eq!(call(&mut broken, j, entry, &[]), Err(Error::InvalidState));
    }

    let restore = |swap: bool| {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module],
            &mut SwapValues(Reader(&stream.0), swap.then_some(&host)),
            |_, _, _, _| None,
        ))
    };
    assert_eq!(restore(true).err(), Some(Error::InvalidState.into()));
    assert!(host.faults().next.is_none());
    let mut copy = restore(false).unwrap();
    assert_eq!((copy.spent(), copy.live()), (store.spent(), store.live()));
    let restored = copy.instance(i.index()).unwrap();
    assert_eq!(
        call(&mut copy, restored, "test", &[]).unwrap(),
        [Value::I32(1)]
    );
}

/// An immutable module constant cannot change a guest branch across restore.
#[test]
fn restored_immutable_literals() {
    let host = Local::default();
    let source = wat(include_str!("cases/restored_immutable_literals.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    assert_eq!(
        call(&mut store, instance, "read", &[]).unwrap(),
        [Value::I32(7)]
    );
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let first = stream
        .0
        .iter()
        .position(|r| matches!(r, Saved::Value(Value::I32(0))))
        .unwrap();
    // Preserve bit patterns, function identity and prior immutable reads.
    for (offset, substitute) in [
        Saved::Value(Value::I32(1)),
        Saved::Value(Value::I32(1)),
        Saved::Value(Value::I64(0)),
        Saved::Value(Value::F32(0)),
        Saved::Value(Value::F64(f64::NAN.to_bits())),
        Saved::Value(Value::V128([0; 16])),
        stream.0[first + 7].clone(),
        stream.0[first + 6].clone(),
        // Integer overflow and operand order are fixed by the guest instruction.
        Saved::Value(Value::I32(1)),
        Saved::Value(Value::I64(1)),
        // Immediate references preserve the low bits of their operands.
        stream.0[first + 11].clone(),
        stream.0[first + 10].clone(),
        // Wrapping subtraction produces only the bit discarded by ref.i31.
        stream.0[first + 10].clone(),
        Saved::Value(Value::I32(1)),
        Saved::Value(Value::I64(5)),
        // Widening the result to anyref or eqref preserves the low 31 bits.
        stream.0[first + 10].clone(),
        stream.0[first + 11].clone(),
        // Wrapping and unwrapping retain the same immutable payload.
        stream.0[first + 10].clone(),
        stream.0[first + 19].clone(),
        stream.0[first + 18].clone(),
    ]
    .into_iter()
    .enumerate()
    {
        let mut bad = stream.0.clone();
        bad[first + offset] = substitute;
        assert_eq!(restore(&bad).err(), Some(SnapshotError::Identity));
    }
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&copy).0, checkpoint);
    let peer = copy.instance(instance.index()).unwrap();
    assert_eq!(call(&mut copy, peer, "read", &[]).unwrap(), [Value::I32(7)]);
}

/// Converted globals retain the identity of a prior reference or null.
#[test]
fn restored_reference_projections() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/restored_reference_projections.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (saved, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let first = stream
        .0
        .iter()
        .position(|r| matches!(r, Saved::Value(Value::Ref(_))))
        .unwrap();
    for (target, donor) in [(4, 1), (2, 3), (5, 2), (6, 1)] {
        let mut changed = stream.0.clone();
        changed[first + target] = stream.0[first + donor].clone();
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&copy).0, saved);
    let peer = copy.instance(instance.index()).unwrap();
    assert_eq!(call(&mut copy, peer, "read", &[]).unwrap(), [Value::I32(7)]);
}

/// A run of aliases with a new grant pays once for each long integer initializer.
#[test]
fn repeated_changed_grant() {
    const STEPS: usize = 200;
    let host = Local::default();
    let provider = wat(include_str!("cases/repeated_changed_grant.wat"));
    let source = parse(&host, &provider, Limits::default()).unwrap();
    let additions = include_str!("cases/add_one.raw.wat").repeat(STEPS);
    let bytes = wat(&format!(
        include_str!("cases/repeated_changed_grant.wat.in"),
        additions = additions
    ));
    let image = parse(&host, &bytes, Limits::default()).unwrap();
    let mut policy = Policy::default();
    policy.set(
        Resource::VerifyWork,
        Limit::Finite(provider.len() + bytes.len() + STEPS * 5),
    );
    let mut store = Store::new(&host, policy);
    let root = run(store.instantiate(&source, |_, _, _| None)).unwrap();
    for name in ["n", "x", "x", "x", "n"] {
        run(store.instantiate(&image, |s, _, _| s.grant_export(root, name))).unwrap();
    }
    let (cp, stream) = snapshot(&store);
    let modules = [&source, &image, &image, &image, &image, &image];
    let restore = |r: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::permissive(),
            &cp,
            &modules,
            &mut Reader(r),
            |_, _, _, _| None,
        ))
    };
    let mut restored = restore(&stream.0).unwrap();
    assert_eq!(restored.snapshot(&mut Reader(&stream.0)).unwrap(), cp);
    for (i, expected) in [(4, 208), (5, 207)] {
        let instance = restored.instance(i).unwrap();
        assert_eq!(
            call(&mut restored, instance, "read", &[]).unwrap(),
            [Value::I32(expected)]
        );
    }
    let mut changed = stream.0.clone();
    let last = changed
        .iter_mut()
        .rev()
        .find(|r| matches!(r, Saved::Value(Value::I32(208))))
        .unwrap();
    *last = Saved::Value(Value::I32(207));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
}

/// Repeated instances with the same immutable integer inputs can restore
/// each dependent expression using the verification paid for by the image.
#[test]
fn shared_integer_imports() {
    shared_integer_globals(0);
    // When the combined reads no longer fit, the same import still fixes
    // each local result. Allow for the added slots and value checks.
    shared_integer_globals(usize::try_from(u16::BITS).unwrap());
}

fn shared_integer_globals(slots: usize) {
    const READERS: usize = 4;
    const SLOT_AND_VALUE: usize = 2;
    const STEPS: usize = 128;
    let host = Local::default();
    let provider = wat(include_str!("cases/repeated_changed_grant.wat"));
    let source = parse(&host, &provider, Limits::default()).unwrap();
    let additions = include_str!("cases/add_one.raw.wat").repeat(STEPS);
    let padding = include_str!("cases/zero_global.wat").repeat(slots);
    let bytes = wat(&format!(
        include_str!("cases/shared_integer_globals.wat.in"),
        padding = padding,
        additions = additions
    ));
    let image = parse(&host, &bytes, Limits::default()).unwrap();
    let mut policy = Policy::default();
    policy.set(
        Resource::VerifyWork,
        Limit::Finite(provider.len() + bytes.len() + STEPS + slots * READERS * SLOT_AND_VALUE),
    );
    let mut store = Store::new(&host, policy);
    let root = run(store.instantiate(&source, |_, _, _| None)).unwrap();
    // Even a distinct grant can supply the same immutable input.
    let same = run(store.instantiate(&source, |_, _, _| None)).unwrap();
    for root in [root, root, same] {
        run(store.instantiate(&image, |s, _, name| s.grant_export(root, name))).unwrap();
    }
    // An unrelated varying import cannot force another long walk.
    run(store.instantiate(&image, |s, _, _| s.grant_export(same, "n"))).unwrap();
    let (cp, stream) = snapshot(&store);
    let modules = [&source, &source, &image, &image, &image, &image];
    let restore = |r: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::permissive(),
            &cp,
            &modules,
            &mut Reader(r),
            |_, _, _, _| None,
        ))
    };
    let mut restored = restore(&stream.0).unwrap();
    assert_eq!(restored.snapshot(&mut Reader(&stream.0)).unwrap(), cp);
    // Distinct but unchanged inputs also fix their combined result.
    for n in [142, 143, 420] {
        let mut changed = stream.0.clone();
        let last = changed
            .iter_mut()
            .rev()
            .find(|r| matches!(r, Saved::Value(Value::I32(i)) if *i == n))
            .unwrap();
        *last = Saved::Value(Value::I32(136));
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
    // Returning to the leading global cannot erase a distinct varying input.
    let mut changed = stream.0.clone();
    let both = changed
        .iter_mut()
        .rev()
        .find(|r| matches!(r, Saved::Value(Value::I32(8))))
        .unwrap();
    *both = Saved::Value(Value::I32(9));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    for i in 2..modules.len() {
        let root = restored.instance(i).unwrap();
        assert_eq!(
            call(&mut restored, root, "read", &[]).unwrap(),
            [Value::I32(270)]
        );
    }
}

/// Shared immutable calculations can depend on different linked inputs.
#[test]
fn integer_global_imports() {
    let host = Local::default();
    let module = |text| parse(&host, &wat(text), Limits::default()).unwrap();
    let source = module(include_str!("cases/cancelled_global_binding.wat"));
    let image = module(include_str!("cases/integer_global_imports.wat"));
    let mut store = Store::new(&host, Policy::default());
    for n in [3, 5] {
        let g = run(store.new_global(&source, Value::I32(n))).unwrap();
        run(store.instantiate(&image, |s, _, _| s.grant_global(g))).unwrap();
    }
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&source, &image, &source, &image],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut changed = stream.0.clone();
    let value = changed
        .iter_mut()
        .find(|r| matches!(r, Saved::Value(Value::I32(18))))
        .unwrap();
    *value = Saved::Value(Value::I32(12));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    let copy = restore(&stream.0).unwrap();
    assert_eq!(copy.snapshot(&mut Reader(&stream.0)).unwrap(), checkpoint);
}

/// Instances of one image must retain distinct host grants and initializer checks.
#[test]
fn singleton_global_origin() {
    let host = Local::default();
    let module = |text| parse(&host, &wat(text), Limits::default()).unwrap();
    let source = module(include_str!("cases/singleton_global_origin.wat"));
    let alias = module(include_str!("cases/singleton_global_origin_2.wat"));
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&source, |_, _, _| None)).unwrap();
    let g = run(store.new_global(&source, Value::I32(11))).unwrap();
    let b = run(store.instantiate(&alias, |s, _, _| s.grant_global(g))).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&source, &source, &alias],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut changed = stream.0.clone();
    let slot = changed
        .iter_mut()
        .find(|r| matches!(r, Saved::Binding(_)))
        .unwrap();
    *slot = Saved::Binding(Binding::Store(Extern::Global(willclimb::GlobalAddr(0))));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    let mut changed = stream.0.clone();
    let slot = changed
        .iter_mut()
        .find(|r| matches!(r, Saved::Value(Value::I32(7))))
        .unwrap();
    *slot = Saved::Value(Value::I32(99));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    let mut changed = stream.0.clone();
    let value = changed
        .iter()
        .position(|r| matches!(r, Saved::Value(Value::I32(11))))
        .unwrap();
    changed[value - 1] = Saved::Count(0);
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&copy).1.0, stream.0);
    assert_eq!((copy.spent(), copy.live()), (store.spent(), store.live()));
    let alias = copy.instance(b.index()).unwrap();
    assert_eq!(
        call(&mut copy, alias, "read", &[]).unwrap(),
        [Value::I32(11)]
    );
}

/// A host-created global can be granted without exposing its raw address.
#[test]
fn host_global_grant() {
    let host = Local::default();
    let module = |source| parse(&host, &wat(source), Limits::default()).unwrap();
    let source = module(include_str!("cases/cancelled_global_binding.wat"));
    let consumer = module(include_str!("cases/host_global_grant.wat"));
    let mut left = Store::new(&host, Policy::default());
    let mut right = Store::new(&host, Policy::default());
    let first = run(left.new_global(&source, Value::I32(7))).unwrap();
    let second = run(right.new_global(&source, Value::I32(8))).unwrap();
    assert_eq!(first.address(), second.address());
    assert!(matches!(
        right.grant_global(first),
        Some(Err(Error::Argument))
    ));
    let linked = run(right.instantiate(&consumer, |s, _, _| s.grant_global(second))).unwrap();
    assert_eq!(right.global_entry(linked, "g"), Ok(second));

    // Host creation may override the initializer even for immutable globals.
    let (checkpoint, stream) = snapshot(&right);
    let restored = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &[&source, &consumer],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let peer = restored.instance(linked.index()).unwrap();
    let entry = restored.global_entry(peer, "g").unwrap();
    assert_eq!(restored.global(entry), Ok(Value::I32(8)));
    assert_eq!(snapshot(&restored).0, checkpoint);
}

/// A host-created immutable global can name only a function that already exists.
#[test]
fn initialized_global_cannot_call_a_later_instance() {
    let host = Local::default();
    let module = |source| parse(&host, &wat(source), Limits::default()).unwrap();
    let early = module(include_str!(
        "cases/initialized_global_cannot_call_a_later_instance.wat"
    ));
    let source = module(include_str!(
        "cases/initialized_global_cannot_call_a_later_instance_2.wat"
    ));
    let late = module(include_str!(
        "cases/initialized_global_cannot_call_a_later_instance_3.wat"
    ));
    let mut store = Store::new(&host, Policy::default());
    let first = run(store.instantiate(&early, |_, _, _| None)).unwrap();
    let original = store.entry(first, "f").unwrap().value();
    let input = run(store.new_global(&source, original)).unwrap();
    let last = run(store.instantiate(&late, |s, _, _| s.grant_global(input))).unwrap();
    let target = store.export(last, "f").unwrap().func().unwrap();
    let (saved, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&early, &source, &late],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut forged = stream.0.clone();
    let entry = forged
        .iter_mut()
        .find(|r| matches!(r, Saved::Value(Value::Ref(Reference::Func(_)))))
        .unwrap();
    *entry = Saved::Value(Value::Ref(Reference::Func(target)));
    assert_eq!(restore(&forged).err(), Some(SnapshotError::Identity));
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&copy).0, saved);
    let last = copy.instance(last.index()).unwrap();
    assert_eq!(call(&mut copy, last, "call", &[]).unwrap(), [Value::I32(7)]);
}

/// A host-created immutable global cannot capture an object issued by its importer.
#[test]
fn initialized_global_cannot_capture_a_later_object() {
    let host = Local::default();
    let module = |source| parse(&host, &wat(source), Limits::default()).unwrap();
    let early = module(include_str!(
        "cases/initialized_global_cannot_capture_a_later_object.wat"
    ));
    let source = module(include_str!(
        "cases/initialized_global_cannot_capture_a_later_object_2.wat"
    ));
    let late = module(include_str!(
        "cases/initialized_global_cannot_capture_a_later_object_3.wat"
    ));
    let mut store = Store::new(&host, Policy::default());
    let first = run(store.instantiate(&early, |_, _, _| None)).unwrap();
    let mutable = store.global_entry(first, "v").unwrap();
    let original = store.global(mutable).unwrap();
    let input = run(store.new_global(&source, original)).unwrap();
    let last = run(store.instantiate(&late, |s, _, _| s.grant_global(input))).unwrap();
    // The earlier mutable slot may legitimately acquire the newer object.
    let later = store
        .global(store.global_entry(last, "v").unwrap())
        .unwrap();
    run(store.global_set(mutable, later)).unwrap();
    let (saved, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&early, &source, &late],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut forged = stream.0.clone();
    let slot = forged
        .iter_mut()
        .find(|r| matches!(r, Saved::Value(Value::Ref(Reference::Eq(EqRef::Struct(0))))))
        .unwrap();
    *slot = Saved::Value(Value::Ref(Reference::Eq(EqRef::Struct(1))));
    assert_eq!(restore(&forged).err(), Some(SnapshotError::Identity));
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&copy).0, saved);
    let last = copy.instance(last.index()).unwrap();
    assert_eq!(call(&mut copy, last, "read", &[]).unwrap(), [Value::I32(7)]);
}

/// A host-created immutable exception global predates tags issued by its importer.
#[test]
fn initialized_global_cannot_capture_a_later_tag() {
    let host = Local::default();
    let module = |source| parse(&host, &wat(source), Limits::default()).unwrap();
    let early = module(include_str!(
        "cases/initialized_global_cannot_capture_a_later_tag.wat"
    ));
    let source = module(include_str!(
        "cases/initialized_global_cannot_capture_a_later_tag_2.wat"
    ));
    let late = module(include_str!(
        "cases/initialized_global_cannot_capture_a_later_tag_3.wat"
    ));
    let mut store = Store::new(&host, Policy::default());
    let first = run(store.instantiate(&early, |_, _, _| None)).unwrap();
    let old = store.tag_entry(first, "first").unwrap();
    let original = run(store.exception(old, &[])).unwrap();
    let input = run(store.new_global(&source, original.value())).unwrap();
    let last = run(store.instantiate(&late, |s, _, _| s.grant_global(input))).unwrap();
    let new = store.tag_entry(last, "second").unwrap();
    let future = run(store.exception(new, &[])).unwrap();
    let after = run(store.exception(old, &[])).unwrap();
    let (saved, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&early, &source, &late],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    // Returning to the earlier tag cannot legitimize a later exception.
    for target in [future, after] {
        let mut forged = stream.0.clone();
        let slot = forged
            .iter_mut()
            .find(|r| matches!(r, Saved::Value(Value::Ref(Reference::Exn(_)))))
            .unwrap();
        *slot = Saved::Value(Value::Ref(Reference::Exn(target.id())));
        assert_eq!(restore(&forged).err(), Some(SnapshotError::Identity));
    }
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&copy).0, saved);
    let last = copy.instance(last.index()).unwrap();
    assert_eq!(call(&mut copy, last, "read", &[]).unwrap(), [Value::I32(7)]);
}

/// An immutable exception global predates its importer's guest functions.
#[test]
fn initialized_global_cannot_capture_a_later_payload_function() {
    let host = Local::default();
    let module = |source| parse(&host, &wat(source), Limits::default()).unwrap();
    let early = module(include_str!(
        "cases/initialized_global_cannot_capture_a_later_payload_function.wat"
    ));
    let source = module(include_str!(
        "cases/initialized_global_cannot_capture_a_later_tag_2.wat"
    ));
    let late = module(include_str!(
        "cases/initialized_global_cannot_capture_a_later_payload_function_2.wat"
    ));
    let mut s = Store::new(&host, Policy::default());
    let first = run(s.instantiate(&early, |_, _, _| None)).unwrap();
    let original = s.entry(first, "f").unwrap().value();
    let tag = s.tag_entry(first, "t").unwrap();
    let exn = run(s.exception(tag, &[original])).unwrap();
    let input = run(s.new_global(&source, exn.value())).unwrap();
    let last = run(s.instantiate(&late, |s, _, name| {
        if name == "g" {
            s.grant_global(input)
        } else {
            s.grant_export(first, "t")
        }
    }))
    .unwrap();
    let (saved, stream) = snapshot(&s);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&early, &source, &late],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut changed = stream.0.clone();
    let slot = changed
        .iter_mut()
        .rfind(|x| matches!(x, Saved::Value(Value::Ref(Reference::Func(_)))))
        .unwrap();
    *slot = Saved::Value(Value::Ref(Reference::Func(
        s.export(last, "f").unwrap().func().unwrap(),
    )));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    let mut copy = restore(&stream.0).unwrap();
    let root = copy.instance(last.index()).unwrap();
    assert_eq!(snapshot(&copy).0, saved);
    assert_eq!(call(&mut copy, root, "read", &[]).unwrap(), [Value::I32(7)]);
}

/// A retired image cannot select the name the resolver is asked to authorize.
#[test]
fn retired_image_cannot_choose_imports() {
    let host = Local::default();
    let image = |name| {
        let bytes = wat(&format!(
            include_str!("cases/retired_image_cannot_choose_imports.wat.in"),
            name = name
        ));
        parse(&host, &bytes, Limits::default()).unwrap()
    };
    let prefix = image("prefix");
    let old = image("retired");
    let new = image("current");
    for replay in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        for _ in 0..2 {
            run(store.instantiate(&prefix, |s, _, _| s.grant_host(1))).unwrap();
        }
        let first = run(store.instantiate(&old, |_, _, _| {
            host.faults().stale_third = replay;
            None
        }));
        assert_eq!(first, Err(Error::Unlinkable));
        let mut seen = Vec::new();
        let next = run(store.instantiate(&new, |s, _, name| {
            seen.push(name.to_owned());
            s.grant_host(2)
        }));
        if replay {
            assert_eq!(next, Err(Error::InvalidState));
            assert!(seen.is_empty());
        } else {
            assert_eq!(next.unwrap().index(), 2);
            assert_eq!(seen, ["current"]);
        }
    }
}

/// Readback at publication cannot authenticate later reads of a reused slot.
#[test]
fn revoked_after_publication() {
    discarded_grant(false);
}

/// Replaying the provisional module too cannot restore dispatch authority.
#[test]
fn revoked_with_image() {
    discarded_grant(true);
}

fn discarded_grant(replace_instance: bool) {
    let host = Local::default();
    let parse_wat = |source| parse(&host, &wat(source), Limits::default()).unwrap();
    let empty = parse_wat(include_str!("cases/empty.wat"));
    let old = parse_wat(include_str!("cases/discarded_grant.wat"));
    let retry = parse_wat(include_str!("cases/discarded_grant_2.wat"));
    let mut s = Store::new(&host, Policy::default());
    if !replace_instance {
        run(s.instantiate(&empty, |_, _, _| None)).unwrap();
    }
    let failed = run(s.instantiate(&old, |store, _, name| {
        if name == "gate" {
            return store.grant_host(99);
        }
        host.faults().capture = if replace_instance { 2 } else { 1 };
        None
    }));
    assert_eq!(failed, Err(Error::Unlinkable));
    let i = run(s.instantiate(&retry, |store, _, _| store.grant_host(1))).unwrap();
    let entry = s.entry(i, "f").unwrap();
    assert_eq!(host.faults().capture, 0);
    host.faults().show_revoked = true;
    if replace_instance {
        // The host must not see a rejected module as the source of the
        // published instance that happened to reuse its registration.
        assert_eq!(s.sources().map(|rows| rows.len()), Err(Error::InvalidState));
        assert_eq!(s.instance(i.index()), Err(Error::InvalidState));
    }
    assert_eq!(run(s.begin_invoke(entry, &[])), Err(Error::InvalidState));
    assert_eq!(
        s.snapshot(&mut Stream::default()),
        Err(Error::InvalidState.into())
    );
}

/// Binding a new alias must not redirect an older export to a private global.
#[test]
fn displaced_link_address() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/displaced_link_address.wat")),
        Limits::default(),
    )
    .unwrap();
    let alias = parse(
        &host,
        &wat(include_str!("cases/displaced_link_address_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let id = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let entry = store.global_entry(id, "public").unwrap();
    assert_eq!(store.global(entry), Ok(Value::I32(17)));
    let (saved, stream) = snapshot(&store);
    run(store.instantiate(&alias, |s, _, name| {
        let grant = s.grant_export(id, name)?;
        host.faults().next = Some(Damage::SwapFirst);
        Some(grant)
    }))
    .unwrap();
    assert_eq!(host.faults().next, None);
    assert_eq!(
        store.global_entry(id, "public"),
        Err(willclimb::ExportError::Runtime(Error::InvalidState))
    );
    assert!(matches!(
        store.grant_export(id, "public"),
        Some(Err(Error::InvalidState))
    ));
    assert_eq!(store.global(entry), Ok(Value::I32(17)));
    assert_eq!(
        store.snapshot(&mut Stream::default()),
        Err(SnapshotError::Runtime(Error::InvalidState))
    );
    let mut restored = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let i = restored.instance(id.index()).unwrap();
    run(restored.instantiate(&alias, |s, _, name| s.grant_export(i, name))).unwrap();
    let entry = restored.global_entry(i, "public").unwrap();
    assert_eq!(restored.global(entry), Ok(Value::I32(17)));
}

/// A denied link cannot leave an old global alias at a reused slot.
#[test]
fn reject_old_link_address() {
    let host = Local::default();
    let source = parse(
        &host,
        &wat(include_str!("cases/reject_old_link_address.wat")),
        Limits::default(),
    )
    .unwrap();
    let alias = parse(
        &host,
        &wat(include_str!("cases/reject_old_link_address_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let id = run(store.instantiate(&source, |_, _, _| None)).unwrap();
    assert_eq!(
        run(store.instantiate(&alias, |s, _, name| {
            if name == "first" {
                return s.grant_export(id, "b");
            }
            host.faults().next = Some(Damage::SaveRejected);
            None
        })),
        Err(Error::Unlinkable)
    );
    assert_eq!(host.faults().next, None);
    let client = run(store.instantiate(&alias, |s, _, name| {
        if name == "second" {
            host.faults().next = Some(Damage::RestoreRejected);
        }
        s.grant_export(id, "a")
    }))
    .unwrap();
    assert_eq!(host.faults().next, None);
    assert_eq!(
        store.global_entry(client, "alias"),
        Err(willclimb::ExportError::Runtime(Error::InvalidState))
    );
    assert_eq!(
        store.snapshot(&mut Stream::default()),
        Err(Error::InvalidState.into())
    );
    assert_eq!(
        store.global(store.global_entry(id, "a").unwrap()),
        Ok(Value::I32(17))
    );
}

/// Host appends during restore cannot permute equal-typed table references.
#[test]
fn restored_table_keeps_stream_order() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/restored_table_keeps_stream_order.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let t = store.table_entry(i, "t").unwrap();
    let value = Value::Ref(willclimb::HostRef::external(7));
    run(store.table_set(t, 0, value)).unwrap();
    let (saved, stream) = snapshot(&store);
    host.faults().next = Some(Damage::SwapPrefix);
    let copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert!(host.faults().next.is_none());
    let t = copy
        .table_entry(copy.instance(i.index()).unwrap(), "t")
        .unwrap();
    assert_eq!(copy.table_get(t, 0), Ok(value));
    assert_eq!(
        copy.table_get(t, 1),
        Ok(Value::Ref(willclimb::HostRef::NULL))
    );
    assert_eq!((copy.live(), copy.spent()), (saved.memory, saved.fuel));
}

/// Mutable array links may close a cycle across imported tags and immutable boxes.
#[test]
fn shared_exception_cycle() {
    let host = Local::default();
    let provider = parse(
        &host,
        &wat(include_str!("cases/shared_exception_cycle.wat")),
        Limits::default(),
    )
    .unwrap();
    let worker = parse(
        &host,
        &wat(include_str!("cases/shared_exception_cycle_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let p = run(store.instantiate(&provider, |_, _, _| None)).unwrap();
    for _ in 0..2 {
        let i = run(store.instantiate(&worker, |s, _, name| s.grant_export(p, name))).unwrap();
        call(&mut store, i, "seed", &[]).unwrap();
    }
    let (saved, stream) = snapshot(&store);
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&provider, &worker, &worker],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(copy.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
    for reader in [1, 2] {
        let i = copy.instance(reader).unwrap();
        assert_eq!(call(&mut copy, i, "read", &[]), Ok(vec![Value::I32(1)]));
    }
}

/// An immutable field cannot require an earlier wrapper for its own object.
#[test]
fn immutable_wrapper_order() {
    const ORDER: &str = include_str!("cases/order.wat");
    let host = Local::default();
    let module = parse(&host, &wat(ORDER), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    call(&mut store, instance, "seed", &[]).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut changed = stream.0.clone();
    let last = changed
        .iter_mut()
        .rev()
        .find(|record| matches!(record, Saved::Value(Value::Ref(Reference::Null))))
        .unwrap();
    *last = Saved::Value(Value::Ref(Reference::InternalExtern(willclimb::WrappedId(
        1,
    ))));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    let mut copy = restore(&stream.0).unwrap();
    let root = copy.instance(0).unwrap();
    assert_eq!(copy.spent(), store.spent());
    assert_eq!(call(&mut copy, root, "read", &[]).unwrap(), [Value::I32(1)]);
}

/// A saved global alias cannot expose an unexported mutable definition.
#[test]
fn restored_private_global_alias() {
    check_private_alias(
        include_str!("cases/restored_private_global_alias.wat"),
        include_str!("cases/restored_private_global_alias_2.wat"),
        Extern::Global(willclimb::GlobalAddr(1)),
        [42, 99],
    );
}

/// A saved table alias cannot redirect writes to a private table.
#[test]
fn restored_private_table_alias() {
    check_private_alias(
        include_str!("cases/restored_private_table_alias.wat"),
        include_str!("cases/restored_private_table_alias_2.wat"),
        Extern::Table(willclimb::TableAddr(1)),
        [0, 1],
    );
}

/// A saved memory alias cannot redirect writes into an unexported memory.
#[test]
fn restored_private_memory_alias() {
    check_private_alias(
        include_str!("cases/restored_private_memory_alias.wat"),
        include_str!("cases/restored_private_memory_alias_2.wat"),
        Extern::Memory(willclimb::MemoryAddr(1)),
        [17, 0],
    );
}

fn check_private_alias(source: &str, alias: &str, private: Extern, expected: [i32; 2]) {
    let host = Local::default();
    let module = |text| parse(&host, &wat(text), Limits::default()).unwrap();
    let source = module(source);
    let alias = module(alias);
    let mut store = Store::new(&host, Policy::default());
    let a = run(store.instantiate(&source, |_, _, _| None)).unwrap();
    let b = run(store.instantiate(&alias, |s, _, name| s.grant_export(a, name))).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&source, &alias],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut changed = stream.0.clone();
    let binding = changed
        .iter_mut()
        .find(|r| matches!(r, Saved::Binding(_)))
        .unwrap();
    *binding = Saved::Binding(Binding::Store(private));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));

    let mut copy = restore(&stream.0).unwrap();
    assert_eq!((copy.spent(), copy.live()), (store.spent(), store.live()));
    let source = copy.instance(a.index()).unwrap();
    let alias = copy.instance(b.index()).unwrap();
    call(&mut copy, alias, "set", &[]).unwrap();
    assert_eq!(
        call(&mut copy, source, "read", &[]).unwrap(),
        expected.map(Value::I32)
    );
}

/// Every nested allocation before an immutable root belongs to its instance.
#[test]
fn initializer_owners() {
    let host = Local::default();
    let other = parse(
        &host,
        &wat(include_str!("cases/initializer_owners.wat")),
        Limits::default(),
    )
    .unwrap();
    let module = parse(
        &host,
        &wat(include_str!("cases/initializer_owners_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&other, |_, _, _| None)).unwrap();
    let id = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&other, &module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    // Both types fit eqref and have one i32 field, but only one satisfies ref.test.
    let mut bad = stream.0.clone();
    let row = bad
        .windows(4)
        .position(|row| {
            matches!(
                row,
                [
                    Saved::Count(1),
                    Saved::Count(0),
                    Saved::Count(1),
                    Saved::Value(Value::I32(123))
                ]
            )
        })
        .unwrap();
    bad[row] = Saved::Count(0);
    assert_eq!(restore(&bad).err(), Some(SnapshotError::Identity));
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&copy).0, checkpoint);
    let peer = copy.instance(id.index()).unwrap();
    assert_eq!(call(&mut copy, peer, "read", &[]).unwrap(), [Value::I32(1)]);
}

/// A saved tag alias cannot equip another instance to catch a private exception.
#[test]
fn restored_private_tag_alias() {
    let host = Local::default();
    let module = |text| parse(&host, &wat(text), Limits::default()).unwrap();
    let source = module(include_str!("cases/restored_private_tag_alias.wat"));
    let alias = module(include_str!("cases/restored_private_tag_alias_2.wat"));
    let mut store = Store::new(&host, Policy::default());
    let _ = run(store.instantiate(&source, |_, _, _| None)).unwrap();
    let a = run(store.instantiate(&source, |_, _, _| None)).unwrap();
    let b = run(store.instantiate(&alias, |s, _, name| s.grant_export(a, name))).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&source, &source, &alias],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut changed = stream.0.clone();
    let binding = changed
        .iter_mut()
        .find(|r| matches!(r, Saved::Binding(Binding::Store(willclimb::Extern::Tag(_)))))
        .unwrap();
    *binding = Saved::Binding(Binding::Store(willclimb::Extern::Tag(willclimb::TagId(3))));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!((copy.spent(), copy.live()), (store.spent(), store.live()));
    let id = copy.instance(b.index()).unwrap();
    assert_eq!(call(&mut copy, id, "read", &[]).unwrap(), [Value::I32(0)]);
}

/// A shared image pays once for initializer syntax, not once per instance.
#[test]
fn repeated_initializer_work() {
    const COPIES: usize = 16;
    let source = format!(
        include_str!("cases/repeated_initializer_work.wat.in"),
        include_str!("cases/add_one.raw.wat").repeat(64)
    );
    check_initializer_work(&source, COPIES, 4 * COPIES - 1);
}

/// Restoring a default array must not walk the saved cells twice.
#[test]
fn default_array_initializer_work() {
    const CELLS: usize = 1024;
    let source = format!(
        include_str!("cases/default_array_initializer_work.wat.in"),
        CELLS = CELLS
    );
    check_initializer_work(&source, 1, CELLS + 3);
}

/// A shared image funds one walk of a fixed externalized integer initializer.
#[test]
fn repeated_integer_wrapper_work() {
    const COPIES: usize = 6;
    let source = format!(
        include_str!("cases/repeated_integer_wrapper_work.wat.in"),
        include_str!("cases/add_zero.raw.wat").repeat(100),
    );
    check_initializer_work(&source, COPIES, 3 * COPIES + 1);
}

fn check_initializer_work(source: &str, copies: usize, record_work: usize) {
    let host = Local::default();
    let bytes = wat(source);
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let modules = vec![&module; copies];
    // The checkpoint bounds verification even when the receiver has no limit.
    let mut policy = Policy::default();
    policy.set(
        Resource::VerifyWork,
        Limit::Finite(bytes.len() + record_work),
    );
    let mut store = Store::new(&host, policy);
    for m in &modules {
        run(store.instantiate(m, |_, _, _| None)).unwrap();
    }
    let (saved, stream) = snapshot(&store);
    let restored = run(Store::restore(
        &host,
        Policy::permissive(),
        &saved,
        &modules,
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(restored.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
}

/// Explicit constructor operands fix immutable cells after packing.
#[test]
fn direct_constructor_cells() {
    let host = Local::default();
    let source = wat(include_str!("cases/direct_constructor_cells.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let root = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    call(&mut store, root, "write", &[]).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    for original in [17, 65_535, 22, 18] {
        let mut changed = stream.0.clone();
        let cell = changed
            .iter_mut()
            .find(|item| matches!(item, Saved::Value(Value::I32(n)) if *n == original))
            .unwrap();
        *cell = Saved::Value(Value::I32(99));
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
    let mut restored = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&restored).0, checkpoint);
    let root = restored.instance(0).unwrap();
    assert_eq!(
        call(&mut restored, root, "read", &[]).unwrap(),
        [17, 101, 65_535, 22].map(Value::I32)
    );
}

/// Default constructors can only produce zero in immutable slots.
#[test]
fn restored_initializer_defaults() {
    let host = Local::default();
    let source = wat(include_str!("cases/restored_initializer_defaults.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let root = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    call(&mut store, root, "update", &[]).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut zeros = 0;
    for (i, item) in stream.0.iter().enumerate() {
        if matches!(item, Saved::Value(Value::I32(0))) {
            let mut changed = stream.0.clone();
            changed[i] = Saved::Value(Value::I32(1));
            assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
            zeros += 1;
        }
    }
    assert_eq!(zeros, 2);
    // Repeated fills use the packed width. Swapping lengths also fits
    // the element type and leaves the checkpoint's live size unchanged.
    let index = stream
        .0
        .iter()
        .position(|item| matches!(item, Saved::Value(Value::I32(17))))
        .unwrap();
    let mut wrong = stream.0.clone();
    wrong[index] = Saved::Value(Value::I32(18));
    assert_eq!(restore(&wrong).err(), Some(SnapshotError::Identity));
    let mut wrong = stream.0.clone();
    assert!(matches!(wrong[index - 1], Saved::Count(1)));
    assert!(matches!(wrong[index + 3], Saved::Count(0)));
    wrong[index - 1] = Saved::Count(0);
    wrong[index + 3] = Saved::Count(1);
    wrong[index..=index + 3].rotate_left(1);
    assert_eq!(restore(&wrong).err(), Some(SnapshotError::Identity));
    let mut restored = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&restored).0, checkpoint);
    let root = restored.instance(0).unwrap();
    assert_eq!(
        call(&mut restored, root, "read", &[]).unwrap(),
        [Value::I32(7)]
    );
}

/// Two fresh allocations remain distinct through inverse conversions.
#[test]
fn inverse_roots() {
    let host = Local::default();
    let source = wat(include_str!("cases/inverse_roots.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    assert_eq!(
        call(&mut store, instance, "same", &[]).unwrap(),
        [Value::I32(0)]
    );
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&copy).0, checkpoint);
    let instance = copy.instance(0).unwrap();
    assert_eq!(
        call(&mut copy, instance, "same", &[]).unwrap(),
        [Value::I32(0)]
    );
    let mut roots = stream.0.iter().enumerate().filter_map(|(slot, record)| {
        matches!(record, Saved::Value(Value::Ref(Reference::Eq(_)))).then_some(slot)
    });
    let first = roots.next().unwrap();
    // Neither the second global nor the recovered element can alias the first.
    for slot in [roots.next().unwrap(), roots.next().unwrap()] {
        let mut faulty = stream.0.clone();
        faulty[slot] = faulty[first].clone();
        assert_eq!(restore(&faulty).err(), Some(SnapshotError::Identity));
    }
    // A terminal external must wrap its own allocation.
    let mut wrappers = stream.0.iter().enumerate().filter_map(|(slot, record)| {
        matches!(
            record,
            Saved::Value(Value::Ref(Reference::InternalExtern(_)))
        )
        .then_some(slot)
    });
    let global = wrappers.next().unwrap();
    let element = wrappers.next().unwrap();
    for (slot, other) in [(global, element), (element, global)] {
        let mut faulty = stream.0.clone();
        faulty[slot] = faulty[other].clone();
        assert_eq!(restore(&faulty).err(), Some(SnapshotError::Identity));
    }
}

/// Fresh immutable roots must remain distinct, even when their types match.
#[test]
fn immutable_allocations() {
    let host = Local::default();
    let source = wat(include_str!("cases/immutable_allocations.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut origin = Policy::default();
    origin.set(Resource::VerifyWork, Limit::Finite(241));
    let mut store = Store::new(&host, origin);
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    assert_eq!(
        call(&mut store, instance, "same", &[]).unwrap(),
        [Value::I32(0)]
    );
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let first = stream
        .0
        .iter()
        .position(|r| matches!(r, Saved::Value(_)))
        .unwrap();
    // Duplicates, a missing root, the wrong constructor and a reversal
    // all fit the declared nullable eqref type.
    for (offset, substitute) in [
        (1, stream.0[first].clone()),
        (1, Saved::Value(Value::Ref(Reference::Null))),
        (1, stream.0[first + 3].clone()),
        (4, stream.0[first + 3].clone()),
        // A later mutable constructor has the same owner and preserves
        // order. The nested constructor consumes an ordinal of its own.
        (6, stream.0[first + 7].clone()),
    ] {
        let mut bad = stream.0.clone();
        bad[first + offset] = substitute;
        assert_eq!(restore(&bad).err(), Some(SnapshotError::Identity));
    }
    let mut reversed = stream.0.clone();
    reversed.swap(first + 3, first + 4);
    assert_eq!(restore(&reversed).err(), Some(SnapshotError::Identity));

    // A global.get alias and a mutable root redirected after creation
    // are both genuine references to an earlier allocation.
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&copy).0, checkpoint);
    let peer = copy.instance(instance.index()).unwrap();
    assert_eq!(call(&mut copy, peer, "same", &[]).unwrap(), [Value::I32(0)]);

    // The second instance begins after a guest allocation. The saved
    // verification limit still admits both instances at its original
    // boundary. Replaying their initializers would exceed that limit.
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    assert_eq!(
        call(&mut store, instance, "same", &[]).unwrap(),
        [Value::I32(0)]
    );
    let (saved, data) = snapshot(&store);
    let restore = |policy| {
        run(Store::restore(
            &host,
            policy,
            &saved,
            &[&module, &module],
            &mut Reader(&data.0),
            |_, _, _, _| None,
        ))
    };
    let mut short = Policy::default();
    short.set(Resource::VerifyWork, Limit::Finite(240));
    assert_eq!(
        restore(short).err(),
        Some(SnapshotError::Runtime(Error::Limit(Resource::VerifyWork)))
    );
    let copy = restore(Policy::default()).unwrap();
    assert_eq!(snapshot(&copy).0, saved);
}

/// A correctly indexed passive constructor cannot change its immutable fields.
#[test]
fn passive_constructor_fields() {
    let host = Local::default();
    let source = wat(include_str!("cases/passive_constructor_fields.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    for _ in 0..2 {
        let root = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        call(&mut store, root, "read", &[]).unwrap();
        call(&mut store, root, "write", &[]).unwrap();
    }
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module, &module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    // The preceding field is immutable, even after the guest writes its neighbor.
    let mut copy = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&copy).0, checkpoint);
    let mut fields = stream
        .0
        .iter()
        .enumerate()
        .filter(|(_, r)| matches!(r, Saved::Value(Value::I32(7))));
    for i in 0..2 {
        let root = copy.instance(i).unwrap();
        assert_eq!(
            call(&mut copy, root, "read", &[]).unwrap(),
            [Value::I32(0), Value::I32(7)]
        );
        let (index, _) = fields.next().unwrap();
        let mut changed = stream.0.clone();
        changed[index - 1] = Saved::Value(Value::I32(99));
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
}

/// A widened global still carries the concrete type of its final constructor.
#[test]
fn restore_keeps_the_type_of_a_compound_initializer() {
    let host = Local::default();
    let source = wat(include_str!(
        "cases/restore_keeps_the_type_of_a_compound_initializer.wat"
    ));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (checkpoint, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut changed = stream.0.clone();
    let field = changed
        .iter()
        .position(|item| matches!(item, Saved::Value(Value::I32(42))))
        .unwrap();
    assert!(matches!(changed[field - 2], Saved::Count(0)));
    changed[field - 2] = Saved::Count(1);
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    // Saved mutable elements may change, but even compound operands
    // leave the exact array.new_fixed arity in the terminal instruction.
    let mut changed = stream.0.clone();
    let cell = changed
        .iter()
        .position(|item| matches!(item, Saved::Value(Value::I32(3))))
        .unwrap();
    assert!(matches!(changed[cell - 1], Saved::Count(1)));
    assert!(matches!(changed[cell + 3], Saved::Count(1)));
    changed[cell - 1] = Saved::Count(0);
    changed[cell + 3] = Saved::Count(2);
    changed[cell..=cell + 3].rotate_left(1);
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    let mut restored = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&restored).0, checkpoint);
    let root = restored.instance(0).unwrap();
    assert_eq!(
        call(&mut restored, root, "read", &[]).unwrap(),
        [Value::I32(1)]
    );
}

/// Moving a cell preserves the total live size but changes an immutable array's length.
#[test]
fn array_length_with_computed_fill() {
    let host = Local::default();
    for constructor in [
        // The literal or immutable global supplies the last operand.
        include_str!("cases/fixed_array.raw.wat"),
        include_str!("cases/dependent_array.raw.wat"),
    ] {
        let source = wat(&format!(
            include_str!("cases/array_length_with_computed_fill.wat.in"),
            constructor = constructor
        ));
        let module = parse(&host, &source, Limits::default()).unwrap();
        let mut store = Store::new(&host, Policy::default());
        run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let (checkpoint, stream) = snapshot(&store);
        let restore = |records: &[Saved]| {
            run(Store::restore(
                &host,
                Policy::default(),
                &checkpoint,
                &[&module],
                &mut Reader(records),
                |_, _, _, _| None,
            ))
        };
        let mut wrong = stream.0.clone();
        let i = wrong
            .iter()
            .position(|r| matches!(r, Saved::Value(Value::I32(17))))
            .unwrap();
        assert!(matches!(wrong[i - 1], Saved::Count(1)));
        assert!(matches!(wrong[i + 3], Saved::Count(0)));
        wrong[i - 1] = Saved::Count(0);
        wrong[i + 3] = Saved::Count(1);
        wrong[i..=i + 3].rotate_left(1);
        assert_eq!(restore(&wrong).err(), Some(SnapshotError::Identity));
        let mut restored = restore(&stream.0).unwrap();
        assert_eq!(snapshot(&restored).0, checkpoint);
        let root = restored.instance(0).unwrap();
        assert_eq!(
            call(&mut restored, root, "length", &[]).unwrap(),
            [Value::I32(1)]
        );
    }
}

/// A computed array initializer still uses a single packed fill.
#[test]
fn computed_array_fills() {
    let host = Local::default();
    let source = wat(include_str!("cases/computed_array_fills.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let id = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    call(&mut store, id, "write", &[]).unwrap();
    let (saved, data) = snapshot(&store);
    let restore = |rows: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module],
            &mut Reader(rows),
            |_, _, _, _| None,
        ))
    };
    for old in [17, 0] {
        let mut bad = data.0.clone();
        let cell = bad
            .iter_mut()
            .find(|v| matches!(v, Saved::Value(Value::I32(n)) if *n == old))
            .unwrap();
        *cell = Saved::Value(Value::I32(99));
        assert_eq!(restore(&bad).err(), Some(SnapshotError::Identity));
    }
    // Changing every immutable cell preserves uniformity but violates the packed fill.
    let mut uniform = data.0.clone();
    for cell in &mut uniform {
        if *cell == Saved::Value(Value::I32(17)) {
            *cell = Saved::Value(Value::I32(99));
        }
    }
    assert_eq!(restore(&uniform).err(), Some(SnapshotError::Identity));
    // A same-type edit cannot replace a projected struct operand or an entire array fill.
    let immediate = |n| {
        Saved::Value(Value::Ref(Reference::Eq(EqRef::I31(
            willclimb::I31::from_i32(n),
        ))))
    };
    for (old, count) in [(7, 2), (-1, 1)] {
        let mut bad = data.0.clone();
        let mut changed = 0;
        for cell in &mut bad {
            if *cell == immediate(old) {
                *cell = immediate(99);
                changed += 1;
            }
        }
        assert_eq!(changed, count);
        assert_eq!(restore(&bad).err(), Some(SnapshotError::Identity));
    }
    let mut copy = restore(&data.0).unwrap();
    assert_eq!(snapshot(&copy).0, saved);
    let id = copy.instance(0).unwrap();
    assert_eq!(
        call(&mut copy, id, "read", &[]).unwrap(),
        [7, -1, 17, 0, 99].map(Value::I32)
    );
}

/// A passive element retains the same immutable fill in every array cell.
#[test]
fn element_computed_array_fill() {
    let host = Local::default();
    let source = wat(include_str!("cases/element_computed_array_fill.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (saved, data) = snapshot(&store);
    let restore = |rows: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module],
            &mut Reader(rows),
            |_, _, _, _| None,
        ))
    };
    let mut bad = data.0.clone();
    *bad.iter_mut()
        .find(|v| matches!(v, Saved::Value(Value::I32(17))))
        .unwrap() = Saved::Value(Value::I32(99));
    assert_eq!(restore(&bad).err(), Some(SnapshotError::Identity));
    let mut copy = restore(&data.0).unwrap();
    assert_eq!(snapshot(&copy).0, saved);
    let id = copy.instance(0).unwrap();
    assert_eq!(call(&mut copy, id, "read", &[]).unwrap(), [Value::I32(17)]);
}

/// Dropping an entry while reserving operands preserves the last return and checkpoint.
#[test]
fn dropped_entry_admission() {
    use std::pin::pin;
    use std::task::{Context, Waker};

    let host = Local::default();
    let bytes = wat(include_str!("cases/dropped_entry_admission.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut baseline = Store::new(&host, Policy::default());
    let i = run(baseline.instantiate(&module, |_, _, _| None)).unwrap();
    let entry = baseline.entry(i, "echo").unwrap();
    run(baseline.invoke(entry, &[Value::I32(7)])).unwrap();

    let mut policy = Policy::default();
    policy.set(Resource::MemoryBytes, Limit::Finite(baseline.live()));
    let mut store = Store::new(&host, policy);
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let entry = store.entry(i, "echo").unwrap();
    let mut cx = Context::from_waker(Waker::noop());
    {
        let mut previous = pin!(store.begin_invoke(entry, &[Value::I32(7)]));
        while previous.as_mut().poll(&mut cx).is_pending() {
            host.pump.request().unwrap().grant_minimum().unwrap();
        }
    }
    assert_eq!(store.value(0), Ok(Value::I32(7)));
    {
        let wide = store.entry(i, "wide").unwrap();
        let mut waiting = pin!(store.begin_invoke(wide, &[Value::I32(9); 8]));
        assert!(waiting.as_mut().poll(&mut cx).is_pending());
    }
    assert!(host.pump.request().is_none());
    assert_eq!(store.value(0), Ok(Value::I32(7)));
    // Entry and eight arguments, then the copy of both initialized operand slots.
    assert_eq!(store.spent(), baseline.spent() + 1 + 8 + 2);
    assert_eq!(store.live(), baseline.live());
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    let mut restored = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let entry = restored
        .entry(restored.instance(i.index()).unwrap(), "wide")
        .unwrap();
    {
        let mut retry = pin!(restored.begin_invoke(entry, &[Value::I32(9); 8]));
        assert!(retry.as_mut().poll(&mut cx).is_pending());
        host.pump.request().unwrap().grant_maximum().unwrap();
        assert_eq!(run(retry), Ok(willclimb::Step::Return));
    }
    assert_eq!(restored.value(0), Ok(Value::I32(9)));
}

/// A computed right subtree cannot take the identity of its older sibling.
#[test]
fn distinct_constructor_siblings() {
    let host = Local::default();
    let source = wat(include_str!("cases/distinct_constructor_siblings.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (cp, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &cp,
            &[&module],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut changed = stream.0.clone();
    let left = changed
        .iter_mut()
        .find(|r| matches!(r, Saved::Value(Value::Ref(Reference::Eq(EqRef::Struct(0))))))
        .unwrap();
    *left = Saved::Value(Value::Ref(Reference::Eq(EqRef::Struct(1))));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    let mut valid = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&valid).0, cp);
    let root = valid.instance(0).unwrap();
    assert_eq!(
        call(&mut valid, root, "same", &[]).unwrap(),
        [Value::I32(0)]
    );
}

/// Replay limits cannot change fixed scalar fields in later constructor instances.
#[test]
fn repeated_constructor_fields() {
    const ADDS: usize = 128;
    const COPIES: usize = 3;
    let host = Local::default();
    let adds = include_str!("cases/add_one.raw.wat").repeat(ADDS);
    let constructor = format!(
        include_str!("cases/compound_constructor.wat.in"),
        adds = adds
    );
    for (root, read) in [
        (
            format!(
                include_str!("cases/compound_global.wat.in"),
                constructor = constructor
            ),
            include_str!("cases/read_compound_global.raw.wat"),
        ),
        (
            format!(
                include_str!("cases/compound_element.wat.in"),
                constructor = constructor
            ),
            include_str!("cases/read_compound_element.raw.wat"),
        ),
    ] {
        let bytes = wat(&format!(
            include_str!("cases/repeated_constructor_fields.wat.in"),
            root = root,
            read = read
        ));
        let image = parse(&host, &bytes, Limits::default()).unwrap();
        let mut policy = Policy::default();
        policy.set(Resource::VerifyWork, Limit::Finite(bytes.len() + ADDS));
        let mut store = Store::new(&host, policy);
        for _ in 0..COPIES {
            run(store.instantiate(&image, |_, _, _| None)).unwrap();
        }
        let last = store.instance(COPIES - 1).unwrap();
        call(&mut store, last, "write", &[]).unwrap();
        let (saved, stream) = snapshot(&store);
        let restore = |records: &[Saved]| {
            run(Store::restore(
                &host,
                Policy::permissive(),
                &saved,
                &[&image; COPIES],
                &mut Reader(records),
                |_, _, _, _| None,
            ))
        };
        let mut good = restore(&stream.0).unwrap();
        assert_eq!(good.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
        let last = good.instance(COPIES - 1).unwrap();
        assert_eq!(
            call(&mut good, last, "read", &[]).unwrap(),
            [Value::I32(129), Value::I32(23)]
        );
        let mut changed = stream.0.clone();
        *changed
            .iter_mut()
            .rev()
            .find(|r| matches!(r, Saved::Value(Value::I32(129))))
            .unwrap() = Saved::Value(Value::I32(99));
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
}

/// A repeated constructor with no global imports cannot change an inline reference.
#[test]
fn repeated_inline_reference() {
    let host = Local::default();
    let adds = include_str!("cases/add_one.raw.wat").repeat(16);
    let bytes = wat(&format!(
        include_str!("cases/repeated_inline_reference.wat.in"),
        adds = adds
    ));
    let image = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    for _ in 0..2 {
        run(store.instantiate(&image, |_, _, _| None)).unwrap();
    }
    let (saved, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::permissive(),
            &saved,
            &[&image; 2],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut good = restore(&stream.0).unwrap();
    assert_eq!(good.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
    let last = good.instance(1).unwrap();
    assert_eq!(call(&mut good, last, "read", &[]).unwrap(), [Value::I32(0)]);
    for replacement in [
        Reference::Null,
        Reference::Eq(EqRef::I31(willclimb::I31::from_i32(-1))),
        Reference::Eq(EqRef::Struct(0)),
    ] {
        let mut changed = stream.0.clone();
        *changed
            .iter_mut()
            .rev()
            .find(|r| matches!(r, Saved::Value(Value::Ref(Reference::Eq(EqRef::I31(_))))))
            .unwrap() = Saved::Value(Value::Ref(replacement));
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
}

/// Even the first instance binds wrapped and unwrapped operands to their source.
#[test]
fn converted_constructor_operands() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/converted_constructor_operands.wat"));
    let image = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&image, |_, _, _| None)).unwrap();
    let (saved, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::permissive(),
            &saved,
            &[&image],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let wrapped = |id| Reference::InternalExtern(willclimb::WrappedId(id));
    let direct = |bits| Reference::Eq(EqRef::I31(willclimb::I31::from_i32(bits)));
    for (original, replacement) in [(wrapped(1), wrapped(0)), (direct(1), direct(2))] {
        let mut changed = stream.0.clone();
        *changed
            .iter_mut()
            .find(|r| matches!(r, Saved::Value(Value::Ref(id)) if *id == original))
            .unwrap() = Saved::Value(Value::Ref(replacement));
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
    let mut good = restore(&stream.0).unwrap();
    assert_eq!(good.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
    let i = good.instance(0).unwrap();
    assert_eq!(call(&mut good, i, "read", &[]).unwrap(), [Value::I32(1)]);
}

/// A repeated initializer captures the same earlier allocation in its own instance.
#[test]
fn repeated_aggregate_capture() {
    let host = Local::default();
    let adds = include_str!("cases/add_one.raw.wat").repeat(16);
    for (field, wrap, unwrap, original, replacement) in [
        (
            "(ref $x)",
            "",
            "",
            Reference::Eq(EqRef::Struct(3)),
            Reference::Eq(EqRef::Struct(4)),
        ),
        (
            "externref",
            include_str!("cases/externalize.raw.wat"),
            include_str!("cases/internalize_cast.raw.wat"),
            Reference::InternalExtern(willclimb::WrappedId(1)),
            Reference::InternalExtern(willclimb::WrappedId(0)),
        ),
    ] {
        let bytes = wat(&format!(
            include_str!("cases/repeated_aggregate_capture.wat.in"),
            field = field,
            adds = adds,
            wrap = wrap,
            unwrap = unwrap
        ));
        let image = parse(&host, &bytes, Limits::default()).unwrap();
        let mut store = Store::new(&host, Policy::default());
        for _ in 0..2 {
            run(store.instantiate(&image, |_, _, _| None)).unwrap();
        }
        let (saved, stream) = snapshot(&store);
        let restore = |records: &[Saved]| {
            run(Store::restore(
                &host,
                Policy::permissive(),
                &saved,
                &[&image; 2],
                &mut Reader(records),
                |_, _, _, _| None,
            ))
        };
        let mut good = restore(&stream.0).unwrap();
        assert_eq!(good.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
        let last = good.instance(1).unwrap();
        assert_eq!(call(&mut good, last, "read", &[]).unwrap(), [Value::I32(1)]);
        // Leave all global roots intact. A same-type allocation in this
        // instance or a valid wrapper from the first must not replace $x.
        let mut changed = stream.0.clone();
        *changed
            .iter_mut()
            .rev()
            .find(|r| matches!(r, Saved::Value(Value::Ref(id)) if *id == original))
            .unwrap() = Saved::Value(Value::Ref(replacement));
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
}

/// Repeated immutable function captures preserve the defining instance and local index.
#[test]
fn repeated_local_function() {
    let host = Local::default();
    let adds = include_str!("cases/add_one.raw.wat").repeat(16);
    let bytes = wat(&format!(
        include_str!("cases/repeated_local_function.wat.in"),
        adds = adds
    ));
    let image = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    for _ in 0..2 {
        run(store.instantiate(&image, |_, _, _| None)).unwrap();
    }
    let (saved, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::permissive(),
            &saved,
            &[&image; 2],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut good = restore(&stream.0).unwrap();
    assert_eq!(good.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
    let last = good.instance(1).unwrap();
    assert_eq!(call(&mut good, last, "read", &[]).unwrap(), [Value::I32(1)]);
    for addr in [4, 0] {
        let mut changed = stream.0.clone();
        *changed
            .iter_mut()
            .rev()
            .find(|r| matches!(r, Saved::Value(Value::Ref(Reference::Func(_)))))
            .unwrap() = Saved::Value(Value::Ref(Reference::Func(willclimb::FuncAddr(addr))));
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
}

/// A function import can switch from a host binding to an earlier guest definition.
#[test]
fn repeated_imported_function() {
    let host = Local::default();
    let adds = include_str!("cases/add_one.raw.wat").repeat(16);
    let bytes = wat(&format!(
        include_str!("cases/repeated_imported_function.wat.in"),
        adds = adds
    ));
    let image = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let first = run(store.instantiate(&image, |s, _, _| s.grant_host(7))).unwrap();
    run(store.instantiate(&image, |s, _, name| s.grant_export(first, name))).unwrap();
    let (saved, stream) = snapshot(&store);
    let mut restored = run(Store::restore(
        &host,
        Policy::permissive(),
        &saved,
        &[&image; 2],
        &mut Reader(&stream.0),
        |_, _, _, key| Some(key),
    ))
    .unwrap();
    assert_eq!(restored.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
    let last = restored.instance(1).unwrap();
    assert_eq!(
        call(&mut restored, last, "read", &[]).unwrap(),
        [Value::I32(42)]
    );
}

/// Equal integer bindings fix long immutable operands but allow distinct float inputs.
#[test]
fn repeated_imported_constructor() {
    const ADDS: usize = 64;
    let host = Local::default();
    let adds = include_str!("cases/add_one.raw.wat").repeat(ADDS);
    let body = wat(&format!(
        include_str!("cases/repeated_imported_constructor.wat.in"),
        adds = adds
    ));
    let image = parse(&host, &body, Limits::default()).unwrap();
    let provider = |f| {
        let source = wat(&format!(
            include_str!("cases/repeated_imported_constructor_2.wat.in"),
            f = f
        ));
        parse(&host, &source, Limits::default()).unwrap()
    };
    let one = provider("-0");
    let two = provider("0");
    let modules = [&one, &image, &two, &image, &one, &image];
    let mut store = Store::new(&host, Policy::default());
    for m in [&one, &two, &one] {
        let root = run(store.instantiate(m, |_, _, _| None)).unwrap();
        run(store.instantiate(&image, |s, _, name| s.grant_export(root, name))).unwrap();
    }
    let (saved, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::permissive(),
            &saved,
            &modules,
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut good = restore(&stream.0).unwrap();
    assert_eq!(good.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
    for (i, v) in [(1, -0.0f32), (3, 0.0f32), (5, -0.0f32)] {
        let owner = good.instance(i).unwrap();
        assert_eq!(
            call(&mut good, owner, "read", &[]).unwrap(),
            [Value::I32(65), Value::F32(v.to_bits())]
        );
    }
    let mut changed = stream.0.clone();
    *changed
        .iter_mut()
        .rev()
        .filter(|r| matches!(r, Saved::Value(Value::I32(65))))
        .nth(1)
        .unwrap() = Saved::Value(Value::I32(99));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    // Matching bits at distinct import addresses bind the last float cell.
    let mut changed = stream.0.clone();
    *changed
        .iter_mut()
        .rev()
        .find(|r| matches!(r, Saved::Value(Value::F32(0x8000_0000))))
        .unwrap() = Saved::Value(Value::F32(0));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    assert_eq!(snapshot(&restore(&stream.0).unwrap()).0, saved);
}

/// A shared array length remains fixed even if every default cell can change.
#[test]
fn repeated_default_shape() {
    const COPIES: usize = 3;
    const ADDS: usize = 64;
    let host = Local::default();
    let adds = include_str!("cases/add_zero.raw.wat").repeat(ADDS);
    let bytes = wat(&format!(
        include_str!("cases/repeated_default_shape.wat.in"),
        adds = adds
    ));
    let image = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    for _ in 0..COPIES {
        run(store.instantiate(&image, |_, _, _| None)).unwrap();
    }
    let (cp, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::permissive(),
            &cp,
            &[&image; COPIES],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    let mut changed = stream.0.clone();
    let last = changed
        .iter()
        .rposition(|r| matches!(r, Saved::Value(Value::I32(0))))
        .unwrap();
    let cell = last - 4;
    assert!(matches!(changed[cell - 1], Saved::Count(1)));
    assert!(matches!(changed[last - 1], Saved::Count(1)));
    changed[cell - 1] = Saved::Count(0);
    changed[last - 1] = Saved::Count(2);
    changed[cell..last].rotate_left(1);
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    let mut good = restore(&stream.0).unwrap();
    assert_eq!(snapshot(&good).0, cp);
    for i in 0..COPIES {
        let owner = good.instance(i).unwrap();
        assert_eq!(call(&mut good, owner, "len", &[]).unwrap(), [Value::I32(1)]);
    }
}

/// Each import-dependent alias fixes its own immutable constructor cells.
#[test]
fn dependent_constructor_alias() {
    const WORK: usize = 170;
    let host = Local::default();
    let one = parse(
        &host,
        &wat(include_str!("cases/dependent_constructor_alias.wat")),
        Limits::default(),
    )
    .unwrap();
    let two = parse(
        &host,
        &wat(include_str!("cases/dependent_constructor_alias_2.wat")),
        Limits::default(),
    )
    .unwrap();
    let bytes = wat(include_str!("cases/dependent_constructor_alias_3.wat"));
    let m = parse(&host, &bytes, Limits::default()).unwrap();
    let modules = [&one, &m, &two, &m];
    // This checkpoint has exactly enough verification credit for the shared
    // binary and its linked slots. An alias cannot pay for a second replay.
    let mut policy = Policy::default();
    policy.set(Resource::VerifyWork, Limit::Finite(WORK));
    let mut store = Store::new(&host, policy);
    for provider in [&one, &two] {
        let root = run(store.instantiate(provider, |_, _, _| None)).unwrap();
        let grant = store.grant_export(root, "n").unwrap();
        run(store.instantiate(&m, |_, _, _| Some(grant))).unwrap();
    }
    let (cp, s) = snapshot(&store);
    let restore = |s: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &cp,
            &modules,
            &mut Reader(s),
            |_, _, _, _| None,
        ))
    };
    let mut good = restore(&s.0).unwrap();
    assert_eq!(snapshot(&good).0, cp);
    for (i, n, fill) in [(1, 1, 6), (3, 2, 7)] {
        let root = good.instance(i).unwrap();
        assert_eq!(
            call(&mut good, root, "read", &[]).unwrap(),
            [Value::I32(n), Value::I32(fill)]
        );
    }
    // Replacing both cells preserves uniformity and the packed range.
    let mut changed = s.0.clone();
    for cell in changed
        .iter_mut()
        .rev()
        .filter(|r| matches!(r, Saved::Value(Value::I32(7))))
        .take(2)
    {
        *cell = Saved::Value(Value::I32(99));
    }
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
}

fn bind_private_mirror(store: &mut Store<'_, Local>, memory: willclimb::MemoryEntry) -> usize {
    let len = store.memory(memory).unwrap().len();
    let id = willclimb::MirrorId::new(0, 0).unwrap();
    let mut bytes = climb_buffer_bytes::Bytes::new(id, Some(vec![0; len]));
    let mut peer = None;
    let loan = climb_buffer_bytes::private_mirror(id, false, &mut peer, bytes.mirror(len).unwrap());
    willclimb_engine::BridgeMemory::new(store, memory)
        .unwrap()
        .sync_bound(loan, willclimb::SyncDirection::Refresh)
        .unwrap();
    len
}

/// A private memory has no aliases. Restore checks its generation and
/// pending write range before making the native mirror available.
#[test]
fn mirror_metadata_is_checked_during_restore() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "cases/mirror_metadata_is_checked_during_restore.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let memory = store.memory_entry(instance, "mem").unwrap();
    let len = bind_private_mirror(&mut store, memory);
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

/// A mirror strictly between the minimum and final sizes witnesses two
/// positive growths. Both old prefixes and every epoch share the fuel bound.
#[test]
fn intermediate_mirror_requires_a_paid_prefix() {
    const MIRROR_FIELDS: usize = 6;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "cases/intermediate_mirror_requires_a_paid_prefix.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    // A zero delta advances the epoch without paying for a prefix.
    for (first, second) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let memory = store.memory_entry(instance, "mem").unwrap();
        let minimum = store.memory(memory).unwrap().len();
        assert_eq!(
            run(store.memory_grow(memory, first)),
            Ok(willclimb::Growth::Previous(1))
        );
        let len = bind_private_mirror(&mut store, memory);
        assert_eq!(
            run(store.memory_grow(memory, second)),
            Ok(willclimb::Growth::Previous(1 + first))
        );
        let full = store.memory(memory).unwrap().len();
        let (checkpoint, mut stream) = snapshot(&store);
        let restore = |stream: &Stream| {
            run(Store::restore(
                &host,
                Policy::default(),
                &checkpoint,
                &[&module],
                &mut Reader(&stream.0),
                |_, _, _, _| None,
            ))
        };
        let block = stream
            .0
            .iter()
            .position(|r| matches!(r, Saved::Bytes(b) if b.len() == full))
            .unwrap();
        let epoch = block - MIRROR_FIELDS - 1;
        assert_eq!(stream.0[epoch], Saved::Count(2));
        let mut paid = full;
        if first > 0 {
            paid += minimum;
        }
        if second > 0 {
            paid += len;
        }
        stream.0[epoch] = Saved::Count(checkpoint.fuel - paid + 1);
        assert_eq!(restore(&stream).err(), Some(SnapshotError::Identity));
        stream.0[epoch] = Saved::Count(2);
        let restored = restore(&stream).unwrap();
        assert_eq!(restored.live(), store.live());
        assert_eq!(restored.spent(), store.spent());
    }
}

/// Differently linked instances can share the verification of constant i31
/// expressions, including local calculations. Reading an import indirectly binds
/// even the wrapped result to the instance.
#[test]
fn mixed_integer_inputs() {
    const ADDS: usize = 80;
    let host = Local::default();
    let source = wat(include_str!("cases/cancelled_global_binding.wat"));
    let provider = parse(&host, &source, Limits::default()).unwrap();
    let bytes = wat(&format!(
        include_str!("cases/mixed_integer_inputs.wat.in"),
        adds = include_str!("cases/add_one.raw.wat").repeat(ADDS)
    ));
    let m = parse(&host, &bytes, Limits::default()).unwrap();
    let mut policy = Policy::default();
    // Leave less than the work needed to replay even one fixed expression.
    policy.set(
        Resource::VerifyWork,
        Limit::Finite(source.len() + bytes.len() + ADDS),
    );
    let mut store = Store::new(&host, policy);
    for value in [13, 37] {
        let g = run(store.new_global(&provider, Value::I32(value))).unwrap();
        run(store.instantiate(&m, |s, _, _| s.grant_global(g))).unwrap();
    }
    let (cp, records) = snapshot(&store);
    let modules = [&provider, &m, &provider, &m];
    let restore = |stream: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::permissive(),
            &cp,
            &modules,
            &mut Reader(stream),
            |_, _, _, _| None,
        ))
    };
    let mut copy = restore(&records.0).unwrap();
    assert_eq!(snapshot(&copy).0, cp);
    for (i, expected) in [(1, 14), (3, 38)] {
        let peer = copy.instance(i).unwrap();
        assert_eq!(
            call(&mut copy, peer, "read", &[]).unwrap(),
            [Value::I32(expected), Value::I32(80)]
        );
    }
    let positions: Vec<_> = records
        .0
        .iter()
        .enumerate()
        .filter_map(|(i, record)| {
            matches!(
                record,
                Saved::Value(Value::Ref(Reference::InternalExtern(_)))
            )
            .then_some(i)
        })
        .collect();
    assert_eq!(positions.len(), 8);
    for &i in &positions[4..] {
        let mut bad = records.0.clone();
        bad[i] = records.0[positions[0]].clone();
        assert_eq!(restore(&bad).err(), Some(SnapshotError::Identity));
    }
}

/// A leading host override skips the binary initializer. Verify the first
/// real definition once, without treating the override as its value.
#[test]
fn overridden_integer_image() {
    const ADDS: usize = 80;
    const COPIES: usize = 3;
    let host = Local::default();
    let null = Value::Ref(willclimb::HostRef::NULL);
    for (ty, int, suffix, value) in [
        ("i32", "i32", "", Value::I32(-1)),
        ("i64", "i64", "", Value::I64(-2)),
        (
            "anyref",
            "i32",
            include_str!("cases/box_integer.raw.wat"),
            null,
        ),
        (
            "externref",
            "i32",
            include_str!("cases/external_integer.raw.wat"),
            null,
        ),
    ] {
        let adds = format!(include_str!("cases/add_integer.wat.in"), int = int).repeat(ADDS);
        let bytes = wat(&format!(
            include_str!("cases/overridden_integer_image.wat.in"),
            ty = ty,
            int = int,
            adds = adds,
            suffix = suffix
        ));
        let image = parse(&host, &bytes, Limits::default()).unwrap();
        let mut policy = Policy::default();
        policy.set(Resource::VerifyWork, Limit::Finite(bytes.len() + ADDS));
        let mut store = Store::new(&host, policy);
        run(store.new_global(&image, value)).unwrap();
        for _ in 1..COPIES {
            run(store.instantiate(&image, |_, _, _| None)).unwrap();
        }
        let (saved, stream) = snapshot(&store);
        let restore = |records: &[Saved]| {
            run(Store::restore(
                &host,
                Policy::permissive(),
                &saved,
                &[&image; COPIES],
                &mut Reader(records),
                |_, _, _, _| None,
            ))
        };
        let copy = restore(&stream.0).unwrap();
        assert_eq!(copy.snapshot(&mut Reader(&stream.0)).unwrap(), saved);
        let slots: Vec<_> = stream
            .0
            .iter()
            .enumerate()
            .filter_map(|(i, record)| matches!(record, Saved::Value(_)).then_some(i))
            .take(COPIES)
            .collect();
        assert_eq!(slots.len(), COPIES);
        for slot in &slots[1..] {
            let mut bad = stream.0.clone();
            bad[*slot] = stream.0[slots[0]].clone();
            assert_eq!(restore(&bad).err(), Some(SnapshotError::Identity));
        }
    }
}

/// Repeated traps require matching offsets only when the payload could fit.
#[test]
fn local_trap_with_block_imports() {
    for (target, vary, pages) in [
        ("$local", false, 0),
        ("0", false, 0),
        ("0", true, 0),
        ("0", false, 1),
        ("0", true, 1),
    ] {
        const ADDS: usize = 128;
        const INSTANCE_WORK: usize = 400;
        let host = Local::default();
        let adds = include_str!("cases/add_one.raw.wat").repeat(ADDS);
        let provider = wat(&format!(
            include_str!("cases/local_trap_with_block_imports.wat.in"),
            pages = pages,
        ));
        let consumer = wat(&format!(
            include_str!("cases/local_trap_with_block_imports_2.wat.in"),
            target = target,
            adds = adds
        ));
        let p = parse(&host, &provider, Limits::default()).unwrap();
        let c = parse(&host, &consumer, Limits::default()).unwrap();
        let mut policy = Policy::default();
        policy.set(
            Resource::VerifyWork,
            Limit::Finite(provider.len() + consumer.len() + INSTANCE_WORK),
        );
        let mut store = Store::new(&host, policy.clone());
        let a = run(store.instantiate(&p, |_, _, _| None)).unwrap();
        for input in ["a", "b", "c"] {
            assert_eq!(
                run(store.instantiate(&c, |s, _, n| {
                    let name = if vary && n == "a" { input } else { n };
                    s.grant_export(a, name)
                }))
                .err(),
                Some(Error::Trap(Trap::MemoryBounds))
            );
        }
        let (checkpoint, stream) = snapshot(&store);
        let result = run(Store::restore(
            &host,
            policy,
            &checkpoint,
            &[&p, &c, &c, &c],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ));
        if vary && pages != 0 {
            // Once the payload could fit, distinct offsets require metered walks.
            assert_eq!(
                result.err(),
                Some(SnapshotError::Runtime(Error::Limit(Resource::VerifyWork)))
            );
        } else {
            let copy = result.unwrap();
            assert_eq!(copy.snapshot(&mut Reader(&stream.0)).unwrap(), checkpoint);
        }
    }
}

/// An earlier grant cannot force offset replay before a provable bounds trap.
#[test]
fn later_empty_grants() {
    check_later_empty_grants(false);
    check_later_empty_grants(true);
}

fn check_later_empty_grants(first_traps: bool) {
    const ADDS: usize = 256;
    const INSTANCE_WORK: usize = 400;
    let host = Local::default();
    let provider = wat(include_str!("cases/check_later_empty_grants.wat"));
    let adds = include_str!("cases/add_one.raw.wat").repeat(ADDS);
    let last = if first_traps {
        willclimb::module::PAGE_BYTES
    } else {
        0
    };
    let consumer = wat(&format!(
        include_str!("cases/check_later_empty_grants.wat.in"),
        adds = adds,
        last = last
    ));
    let p = parse(&host, &provider, Limits::default()).unwrap();
    let c = parse(&host, &consumer, Limits::default()).unwrap();
    let mut policy = Policy::default();
    policy.set(
        Resource::VerifyWork,
        Limit::Finite(provider.len() + consumer.len() + INSTANCE_WORK),
    );
    let mut store = Store::new(&host, policy.clone());
    let a = run(store.instantiate(&p, |_, _, _| None)).unwrap();
    for (block, input) in [("full", "a"), ("empty", "b"), ("empty", "c")] {
        let error = run(store.instantiate(&c, |s, _, n| {
            s.grant_export(a, if n == "m" { block } else { input })
        }))
        .err();
        assert_eq!(
            error,
            (first_traps || block == "empty").then_some(Error::Trap(Trap::MemoryBounds))
        );
    }
    let (checkpoint, stream) = snapshot(&store);
    let copy = run(Store::restore(
        &host,
        policy,
        &checkpoint,
        &[&p, &c, &c, &c],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!((copy.spent(), copy.live()), (store.spent(), store.live()));
    assert_eq!(copy.snapshot(&mut Reader(&stream.0)).unwrap(), checkpoint);
}

/// A shared image may trap earlier when its preceding import is smaller.
#[test]
fn earlier_imported_block_trap() {
    let host = Local::default();
    let module = |source| parse(&host, &wat(source), Limits::default()).unwrap();
    let p = module(include_str!("cases/earlier_imported_block_trap.wat"));
    let c = module(include_str!("cases/earlier_imported_block_trap_2.wat"));
    let mut store = Store::new(&host, Policy::default());
    let a = run(store.instantiate(&p, |_, _, _| None)).unwrap();
    for (name, trap) in [("full", Trap::MemoryBounds), ("empty", Trap::TableBounds)] {
        assert_eq!(
            run(store.instantiate(&c, |s, _, _| s.grant_export(a, name))).err(),
            Some(Error::Trap(trap))
        );
    }
    let (checkpoint, stream) = snapshot(&store);
    let copy = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &[&p, &c, &c],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(copy.snapshot(&mut Reader(&stream.0)).unwrap(), checkpoint);
    // With the first grant, only the later data could survive.
    let mut changed = stream.0.clone();
    let binding = changed
        .iter_mut()
        .rfind(|r| matches!(r, Saved::Binding(_)))
        .unwrap();
    *binding = Saved::Binding(Binding::Store(store.export(a, "full").unwrap()));
    assert_eq!(
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&p, &c, &c],
            &mut Reader(&changed),
            |_, _, _, _| None
        ))
        .err(),
        Some(SnapshotError::Identity)
    );
}

/// Alias offsets share one image walk even if the first trap left no live segment.
#[test]
fn repeated_segment_trap() {
    const ADDS: usize = 128;
    const COPIES: usize = 3;
    const INSTANCE_WORK: usize = 128;
    let host = Local::default();
    let adds = include_str!("cases/add_one.raw.wat").repeat(ADDS);
    let memory = wat(&format!(
        include_str!("cases/repeated_segment_trap.wat.in"),
        adds = adds
    ));
    // Different function grants change neither the offset nor the bound.
    let table = wat(&format!(
        include_str!("cases/repeated_segment_trap_2.wat.in"),
        adds = adds
    ));
    let m = parse(&host, &memory, Limits::default()).unwrap();
    let t = parse(&host, &table, Limits::default()).unwrap();
    let mut policy = Policy::default();
    policy.set(
        Resource::VerifyWork,
        Limit::Finite(memory.len() + table.len() + INSTANCE_WORK),
    );
    let mut store = Store::new(&host, policy);
    let mut modules = Vec::new();
    for key in 0..u32::try_from(COPIES).unwrap() {
        for (module, trap) in [(&m, Trap::MemoryBounds), (&t, Trap::TableBounds)] {
            assert_eq!(
                run(store.instantiate(module, |s, _, _| s.grant_host(key))).err(),
                Some(Error::Trap(trap))
            );
            if key == 0 {
                let root = store.instance(modules.len()).unwrap();
                call(&mut store, root, "retire", &[]).unwrap();
            }
            modules.push(module);
        }
    }
    let (checkpoint, stream) = snapshot(&store);
    let saved = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &modules,
        &mut Reader(&stream.0),
        |_, _, _, key| Some(key),
    ))
    .unwrap();
    let (restored, content) = snapshot(&saved);
    assert_eq!(checkpoint, restored);
    assert_eq!(stream.0, content.0);
}

/// A later survivor cannot move an image's first possible trap earlier.
#[test]
fn earlier_alias_survivor() {
    let host = Local::default();
    let image = |offset| {
        wat(&format!(
            include_str!("cases/earlier_alias_survivor.wat.in"),
            offset = offset
        ))
    };
    let early = image(1);
    let late = image(0);
    let a = parse(&host, &early, Limits::default()).unwrap();
    let b = parse(&host, &late, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    for _ in 0..2 {
        assert_eq!(
            run(store.instantiate(&a, |_, _, _| None)).err(),
            Some(Error::Trap(Trap::TableBounds))
        );
    }
    let root = store.instance(0).unwrap();
    call(&mut store, root, "retire", &[]).unwrap();
    let (cp, mut stream) = snapshot(&store);
    let restore = |m, records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &cp,
            &[m, m],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
        .err()
    };
    assert_eq!(restore(&a, &stream.0), None);
    let header = stream
        .0
        .iter()
        .position(|r| matches!(r,Saved::Bytes(v) if *v==early))
        .unwrap();
    stream.0[header] = Saved::Bytes(late);
    assert_eq!(restore(&b, &stream.0), Some(SnapshotError::Identity));
}

/// A verified local trap can only cross aliases with matching integer inputs.
#[test]
fn imported_segment_trap() {
    const ADDS: usize = 128;
    const INSTANCE_WORK: usize = 400;
    let host = Local::default();
    let provider = wat(include_str!("cases/imported_segment_trap.wat"));
    let adds = include_str!("cases/add_one.raw.wat").repeat(ADDS);
    let bytes = wat(&format!(
        include_str!("cases/imported_segment_trap.wat.in"),
        adds = adds
    ));
    let source = parse(&host, &provider, Limits::default()).unwrap();
    let image = parse(&host, &bytes, Limits::default()).unwrap();
    let mut policy = Policy::default();
    policy.set(
        Resource::VerifyWork,
        Limit::Finite(provider.len() + bytes.len() + INSTANCE_WORK),
    );
    let mut store = Store::new(&host, policy);
    let root = run(store.instantiate(&source, |_, _, _| None)).unwrap();
    for _ in 0..3 {
        assert_eq!(
            run(store.instantiate(&image, |s, _, name| s.grant_export(root, name))).err(),
            Some(Error::Trap(Trap::TableBounds))
        );
    }
    // The first copy no longer supplies a live element as evidence.
    let first = store.instance(1).unwrap();
    call(&mut store, first, "retire", &[]).unwrap();
    let (cp, stream) = snapshot(&store);
    let restore = |r: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::permissive(),
            &cp,
            &[&source, &image, &image, &image],
            &mut Reader(r),
            |_, _, _, _| None,
        ))
    };
    let restored = restore(&stream.0).unwrap();
    assert_eq!(restored.snapshot(&mut Reader(&stream.0)).unwrap(), cp);
    // The last grant now makes the active element fit. A cached first
    // failure would wrongly permit that element to survive initialization.
    let mut changed = stream.0.clone();
    let binding = changed
        .iter_mut()
        .rev()
        .find(|r| matches!(r, Saved::Binding(_)))
        .unwrap();
    *binding = Saved::Binding(Binding::Store(Extern::Global(willclimb::GlobalAddr(1))));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
}

/// Unrelated integer imports cannot change a trap at a fixed or input-dependent offset.
#[test]
fn independent_segment_inputs() {
    const ADDS: usize = 128;
    const INSTANCE_WORK: usize = 400;
    let host = Local::default();
    let source = wat(include_str!("cases/independent_segment_inputs.wat"));
    let provider = parse(&host, &source, Limits::default()).unwrap();
    let adds = include_str!("cases/add_one.raw.wat").repeat(ADDS);
    // A dense input set exceeds the relative mask by one slot in
    // each direction. Every imported slot still contributes to the trap.
    let mut dense = String::from(include_str!("cases/first_dense_input.raw.wat"));
    for i in (3..=18).chain([1, 19]) {
        dense.push_str(&format!(
            include_str!("cases/add_dense_input.wat.in"),
            i = i
        ));
    }
    for (segment, trap, extra) in [
        // Even changing the actual offset cannot make this segment fit.
        (
            format!(
                include_str!("cases/impossible_data_segment.wat.in"),
                adds = adds
            ),
            Trap::MemoryBounds,
            0,
        ),
        (
            format!(
                include_str!("cases/offset_data_segment.wat.in"),
                adds = adds
            ),
            Trap::MemoryBounds,
            0,
        ),
        (
            format!(
                include_str!("cases/single_input_element.wat.in"),
                adds = adds
            ),
            Trap::TableBounds,
            0,
        ),
        (
            format!(include_str!("cases/two_input_element.wat.in"), adds = adds),
            Trap::TableBounds,
            0,
        ),
        // Reading lower indices last must retain both high dependencies,
        // even when the last imported slot lies beyond an absolute mask.
        (
            format!(include_str!("cases/high_input_element.wat.in"), adds = adds),
            Trap::TableBounds,
            15,
        ),
        (
            format!(
                include_str!("cases/dense_input_element.wat.in"),
                adds = adds,
                dense = dense
            ),
            Trap::TableBounds,
            17,
        ),
    ] {
        let imports = include_str!("cases/padding_import.wat").repeat(extra);
        let bytes = wat(&format!(
            include_str!("cases/independent_segment_inputs.wat.in"),
            imports = imports,
            segment = segment
        ));
        let image = parse(&host, &bytes, Limits::default()).unwrap();
        let mut policy = Policy::default();
        policy.set(
            Resource::VerifyWork,
            Limit::Finite(source.len() + bytes.len() + INSTANCE_WORK),
        );
        let mut store = Store::new(&host, policy);
        let root = run(store.instantiate(&provider, |_, _, _| None)).unwrap();
        let mut modules = vec![&provider];
        for name in ["a", "b", "b"] {
            assert_eq!(
                run(store.instantiate(&image, |s, _, field| s
                    .grant_export(root, if field.is_empty() { name } else { field })))
                .err(),
                Some(Error::Trap(trap))
            );
            // Only the unreachable second segment survives. Its different
            // offset cannot invalidate the earlier trap in guest execution.
            if matches!(trap, Trap::MemoryBounds) {
                let instance = store.instance(modules.len()).unwrap();
                call(&mut store, instance, "retire", &[]).unwrap();
            }
            modules.push(&image);
        }
        let (cp, stream) = snapshot(&store);
        let restore = |records: &[Saved]| {
            run(Store::restore(
                &host,
                Policy::default(),
                &cp,
                &modules,
                &mut Reader(records),
                |_, _, _, _| None,
            ))
        };
        assert_eq!(snapshot(&restore(&stream.0).unwrap()).0, cp);
        // Replacing the actual input makes this element fit. A cached
        // failure from another instance cannot authorize the survivor.
        if matches!(trap, Trap::TableBounds) {
            let mut changed = stream.0.clone();
            let binding = changed
                .iter_mut()
                .rev()
                .find(|r| matches!(r, Saved::Binding(_)))
                .unwrap();
            *binding = Saved::Binding(Binding::Store(Extern::Global(willclimb::GlobalAddr(1))));
            assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
        }
        let restored = restore(&stream.0).unwrap();
        assert_eq!(restored.snapshot(&mut Reader(&stream.0)).unwrap(), cp);
    }
}

/// Repeated imports can share a trap only while the selected block justifies it.
#[test]
fn imported_block_trap() {
    verify_imported_block(false);
}

/// A stable catalog ID must survive reuse under the same verification budget.
#[test]
fn catalog_block_trap() {
    verify_imported_block(true);
}

fn verify_imported_block(catalog: bool) {
    const ADDS: usize = 128;
    const INSTANCE_WORK: usize = 400;
    let adds = include_str!("cases/add_one.raw.wat").repeat(ADDS);
    for (exports, imports, trap) in [
        (
            include_str!("cases/verify_memory_exports.wat"),
            format!(
                include_str!("cases/verify_imported_memory.wat.in"),
                adds = adds
            ),
            Trap::MemoryBounds,
        ),
        (
            include_str!("cases/verify_table_exports.wat"),
            format!(
                include_str!("cases/verify_imported_table.wat.in"),
                adds = adds
            ),
            Trap::TableBounds,
        ),
    ] {
        let host = Local::default();
        let provider = wat(exports);
        let bytes = wat(&imports);
        let source = parse(&host, &provider, Limits::default()).unwrap();
        let image = parse(&host, &bytes, Limits::default()).unwrap();
        let mut retained = None;
        let image = if catalog {
            image
                .retain(usize::MAX, |m| Ok::<_, ()>(&*retained.insert(m)))
                .unwrap()
        } else {
            &image
        };
        let mut policy = Policy::default();
        policy.set(
            Resource::VerifyWork,
            Limit::Finite(provider.len() + bytes.len() + INSTANCE_WORK),
        );
        let mut store = Store::new(&host, policy);
        let root = run(store.instantiate(&source, |_, _, _| None)).unwrap();
        // Both offsets are exactly at the end of the middle block.
        for name in ["small", "one", "one"] {
            assert_eq!(
                run(store.instantiate(image, |s, _, _| s.grant_export(root, name))).err(),
                Some(Error::Trap(trap))
            );
        }
        let (cp, stream) = snapshot(&store);
        let restore = |r: &[Saved]| {
            run(Store::restore(
                &host,
                Policy::permissive(),
                &cp,
                &[&source, image, image, image],
                &mut Reader(r),
                |_, _, _, _| None,
            ))
        };
        let restored = restore(&stream.0).unwrap();
        assert_eq!(restored.snapshot(&mut Reader(&stream.0)).unwrap(), cp);
        let expected = catalog.then_some(usize::MAX);
        let sources = restored.sources().unwrap();
        assert_eq!(sources.len(), 4);
        for (_, id) in sources.skip(1) {
            assert_eq!(id, expected);
        }
        // The previous copy's trap cannot excuse a live segment that fits.
        let mut changed = stream.0.clone();
        let binding = changed
            .iter_mut()
            .rev()
            .find(|r| matches!(r, Saved::Binding(_)))
            .unwrap();
        *binding = Saved::Binding(Binding::Store(store.export(root, "big").unwrap()));
        assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    }
}

/// Reaching a later segment through a larger import requires its own inputs.
#[test]
fn successive_imported_traps() {
    let host = Local::default();
    let module = |source| parse(&host, &wat(source), Limits::default()).unwrap();
    let p = module(include_str!("cases/successive_imported_traps.wat"));
    let c = module(include_str!("cases/successive_imported_traps_2.wat"));
    let mut store = Store::new(&host, Policy::default());
    let root = run(store.instantiate(&p, |_, _, _| None)).unwrap();
    for (table, offset) in [("empty", "zero"), ("full", "one"), ("full", "one")] {
        assert_eq!(
            run(store.instantiate(&c, |s, _, n| {
                s.grant_export(root, if n == "table" { table } else { offset })
            }))
            .err(),
            Some(Error::Trap(Trap::TableBounds))
        );
    }
    let (cp, stream) = snapshot(&store);
    let restore = |records: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &cp,
            &[&p, &c, &c, &c],
            &mut Reader(records),
            |_, _, _, _| None,
        ))
    };
    // The second instance's later trap does not apply to the first offset grant.
    let mut changed = stream.0.clone();
    let binding = changed
        .iter_mut()
        .rfind(|r| matches!(r, Saved::Binding(_)))
        .unwrap();
    *binding = Saved::Binding(Binding::Store(store.export(root, "zero").unwrap()));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    // The same offset fits a larger table even when two instances share it.
    let mut changed = stream.0.clone();
    let binding = changed
        .iter_mut()
        .rev()
        .filter(|r| matches!(r, Saved::Binding(_)))
        .nth(1)
        .unwrap();
    *binding = Saved::Binding(Binding::Store(store.export(root, "larger").unwrap()));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
    let restored = restore(&stream.0).unwrap();
    assert_eq!(restored.snapshot(&mut Reader(&stream.0)).unwrap(), cp);
}

/// Reaching a later trap through a larger grant reuses that site's inputs,
/// even if an unrelated integer grant changed.
#[test]
fn later_trap_with_unrelated_grant() {
    repeated_offset("one", false);
}

/// The later instances share an offset grant absent from the first.
#[test]
fn later_trap_with_shared_alternate_grant() {
    repeated_offset("zero", false);
}

/// A displaced trap is still valid when the shorter table grant returns.
#[test]
fn alternating_table_traps() {
    repeated_offset("one", true);
}

fn repeated_offset(initial: &str, alternate: bool) {
    const ADDS: usize = 512;
    const COPIES: usize = 8;
    const INSTANCE_WORK: usize = 2500;
    let host = Local::default();
    let exports = wat(include_str!("cases/repeated_offset.wat"));
    let imports = wat(&format!(
        include_str!("cases/repeated_offset.wat.in"),
        include_str!("cases/add_zero.raw.wat").repeat(ADDS)
    ));
    let provider = parse(&host, &exports, Limits::default()).unwrap();
    let consumer = parse(&host, &imports, Limits::default()).unwrap();
    let mut policy = Policy::default();
    policy.set(
        Resource::VerifyWork,
        Limit::Finite(exports.len() + imports.len() + INSTANCE_WORK),
    );
    let mut store = Store::new(&host, policy);
    let root = run(store.instantiate(&provider, |_, _, _| None)).unwrap();
    let mut modules = vec![&provider];
    for i in 0..COPIES {
        modules.push(&consumer);
        let trap = run(store.instantiate(&consumer, |s, _, name| {
            let grant = match (i, name) {
                (0, "table") => "small",
                (_, "table") if alternate && i.is_multiple_of(2) => "small",
                (_, "table") => "large",
                (0, "unused") => "zero",
                (0, "offset") => initial,
                _ => "one",
            };
            s.grant_export(root, grant)
        }));
        assert_eq!(trap.err(), Some(Error::Trap(Trap::TableBounds)));
    }
    let (cp, stream) = snapshot(&store);
    let restored = run(Store::restore(
        &host,
        Policy::permissive(),
        &cp,
        &modules,
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(restored.snapshot(&mut Reader(&stream.0)).unwrap(), cp);
}

/// A cached wrapper still requires a live loan for either direction of lookup.
#[test]
fn stopped_wrapper_loan() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/empty.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let value = |n| willclimb::HostRef::i31(willclimb::I31::from_i32(n));
    let first = run(store.wrap_extern(value(0))).unwrap();
    for n in 1..4 {
        run(store.wrap_extern(value(n))).unwrap();
    }
    let usage = (store.spent(), store.live());
    host.faults().cancel_read = Some((4, 0, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(store.internal_extern(first), Err(Error::Cancelled));
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(store.internal_extern(first), Ok(value(0)));
    host.faults().cancel_read = Some((4, 0, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(run(store.wrap_extern(value(0))), Err(Error::Cancelled));
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(run(store.wrap_extern(value(0))), Ok(first));
    assert_eq!((store.spent(), store.live()), (usage.0 + 8, usage.1));
}

/// No host reference can be issued from a read which stopped its payer.
#[test]
fn stopped_value_loans() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_value_loans.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let g = store.global_entry(i, "g").unwrap();
    let t = store.tag_entry(i, "t").unwrap();
    let value = Value::Ref(willclimb::HostRef::external(42));
    run(store.global_set(g, value)).unwrap();
    let exception = run(store.exception(t, &[value; 3])).unwrap();
    let usage = (store.spent(), store.live());
    host.faults().cancel_read = Some((1, 0, std::sync::Arc::clone(&host.cancelled)));
    let scalar = store.global(g);
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(scalar, Err(Error::Cancelled));
    host.faults().resume_read = Some(std::sync::Arc::clone(&host.cancelled));
    for extent in [1, 3] {
        host.faults().cancel_read = Some((extent, 0, std::sync::Arc::clone(&host.cancelled)));
        let list = store
            .exception_payload(exception)
            .map(|(_, args)| args.get(2));
        assert_eq!(list, Err(Error::Cancelled));
        assert!(host.cancelled.swap(false, SeqCst));
    }
    host.faults().resume_read = None;
    assert_eq!(store.global(g), Ok(value));
    assert_eq!(
        store.exception_payload(exception).unwrap().1.get(2),
        Some(value)
    );
    assert_eq!((store.spent(), store.live()), usage);
}

/// A cancellation raised by a sealed payload loan hides both native bytes
/// and table references from the embedder without changing the checkpoint.
#[test]
fn stopped_payload_read() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_payload_read.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let m = store.memory_entry(i, "m").unwrap();
    let t = store.table_entry(i, "t").unwrap();
    let reference = Value::Ref(willclimb::HostRef::external(42));
    store.memory_mut(m).unwrap()[0] = 23;
    run(store.table_set(t, 0, reference)).unwrap();
    let saved = snapshot(&store).0;
    let live = store.live();
    let len = store.memory(m).unwrap().len();
    host.faults().cancel_read = Some((len, 0, std::sync::Arc::clone(&host.cancelled)));
    let byte = store.memory(m).map(|slice| slice[0]);
    assert!(host.cancelled.swap(false, SeqCst));
    host.faults().cancel_read = Some((7, 0, std::sync::Arc::clone(&host.cancelled)));
    let item = store.table_get(t, 0);
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!((byte, item), (Err(Error::Cancelled), Err(Error::Cancelled)));
    assert_eq!(store.memory(m).unwrap()[0], 23);
    assert_eq!(store.table_get(t, 0), Ok(reference));
    assert_eq!(store.live(), live);
    assert_eq!(snapshot(&store).0, saved);
}

/// A stop during the directory probe must prevent a second, destructive
/// host loan. Both block addresses must survive for the next checkpoint.
#[test]
fn stopped_directory_probe() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_directory_probe.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    for table in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let m = store.memory_entry(i, "m").unwrap();
        let t = store.table_entry(i, "t").unwrap();
        let value = Value::Ref(willclimb::HostRef::external(42));
        let before = store.live();
        // Table admission first reads the declared type.
        host.faults().cancel_read = Some((
            2,
            usize::from(table),
            std::sync::Arc::clone(&host.cancelled),
        ));
        host.faults().next = Some(Damage::SwapFirst);
        let error = if table {
            run(store.table_set(t, 0, value)).err()
        } else {
            store.memory_mut(m).err()
        };
        assert!(host.cancelled.swap(false, SeqCst));
        let damage = host.faults().next.take();
        let captured = store.snapshot(&mut Stream::default()).err();
        assert_eq!(
            (error, damage, captured),
            (Some(Error::Cancelled), Some(Damage::SwapFirst), None)
        );
        assert_eq!(store.live(), before);
        assert!(store.memory_mut(m).unwrap().is_empty());
        run(store.table_set(t, 0, value)).unwrap();
        assert_eq!(store.table_get(t, 0), Ok(value));
    }
}

/// A sparse read can inherit a later peer's result only when both the
/// prefix before its first changed import and the remaining inputs agree.
#[test]
fn repeated_sparse_grants() {
    const STEPS: usize = 200;
    let host = Local::default();
    let provider = wat(include_str!("cases/repeated_sparse_grants.wat"));
    let source = parse(&host, &provider, Limits::default()).unwrap();
    let padding = include_str!("cases/unused_global_import.wat").repeat(18);
    let additions = include_str!("cases/add_one.raw.wat").repeat(STEPS);
    let bytes = wat(&format!(
        include_str!("cases/repeated_sparse_grants.wat.in"),
        padding = padding,
        additions = additions
    ));
    let image = parse(&host, &bytes, Limits::default()).unwrap();
    let mut policy = Policy::default();
    policy.set(
        Resource::VerifyWork,
        Limit::Finite(provider.len() + bytes.len() + STEPS * 13),
    );
    let mut store = Store::new(&host, policy);
    let root = run(store.instantiate(&source, |_, _, _| None)).unwrap();
    let mut modules = vec![&source];
    let masks = [0, 1, 1, 3, 3, 2, 2, 1, 4, 4];
    for mask in masks {
        run(store.instantiate(&image, |s, _, name| {
            let grant = match name {
                "a" if mask & 1 != 0 => "one",
                "a" | "b" if mask == 4 => "two",
                "b" if mask & 2 != 0 => "two",
                _ => "zero",
            };
            s.grant_export(root, grant)
        }))
        .unwrap();
        modules.push(&image);
    }
    let (cp, stream) = snapshot(&store);
    let restore = |r: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::permissive(),
            &cp,
            &modules,
            &mut Reader(r),
            |_, _, _, _| None,
        ))
    };
    let mut restored = restore(&stream.0).unwrap();
    assert_eq!(restored.snapshot(&mut Reader(&stream.0)).unwrap(), cp);
    for (i, mask) in masks.into_iter().enumerate() {
        let peer = restored.instance(i + 1).unwrap();
        assert_eq!(
            call(&mut restored, peer, "read", &[]).unwrap(),
            [Value::I32(200 + mask)]
        );
    }
    let mut changed = stream.0.clone();
    let last = changed
        .iter_mut()
        .rev()
        .find(|r| matches!(r, Saved::Value(Value::I32(202))))
        .unwrap();
    *last = Saved::Value(Value::I32(203));
    assert_eq!(restore(&changed).err(), Some(SnapshotError::Identity));
}

/// A vacancy request cannot erase a stop raised by the table prefix probe.
#[test]
fn cancelled_table_prefix_cannot_enable_vacancy() {
    const PREFIX: usize = 97;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "cases/cancelled_table_prefix_cannot_enable_vacancy.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let (saved, stream) = snapshot(&store);
    host.faults().cancel_read = Some((PREFIX, 0, std::sync::Arc::clone(&host.cancelled)));
    host.faults().resume_read = Some(std::sync::Arc::clone(&host.cancelled));
    let restore = || {
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
    };
    let result = restore();
    assert!(host.faults().cancel_read.is_none());
    assert_eq!(result.err(), Some(SnapshotError::Runtime(Error::Cancelled)));
    host.cancelled.store(false, SeqCst);
    let restored = restore().unwrap();
    let (copy, records) = snapshot(&restored);
    assert_eq!(copy, saved);
    assert_eq!(records.0, stream.0);
}

/// A stop while granting the import cannot run a start function that grows
/// the provider's table. The same grant works from the prior checkpoint.
#[test]
fn stopped_export_link() {
    let host = Local::default();
    let provider = parse(
        &host,
        &wat(include_str!("cases/stopped_export_link.wat")),
        Limits::default(),
    )
    .unwrap();
    let importer = parse(
        &host,
        &wat(include_str!("cases/stopped_export_link_importer.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&provider, |_, _, _| None)).unwrap();
    let t = store.table_entry(i, "t").unwrap();
    let (saved, stream) = snapshot(&store);
    let failed = run(store.instantiate(&importer, |s, _, n| {
        host.faults().cancel_read = Some((2, 0, std::sync::Arc::clone(&host.cancelled)));
        host.faults().resume_read = Some(std::sync::Arc::clone(&host.cancelled));
        s.grant_export(i, n)
    }));
    assert!(host.faults().cancel_read.is_none());
    host.faults().resume_read = None;
    host.cancelled.store(false, SeqCst);
    assert_eq!(
        failed,
        Err(Error::Cancelled),
        "table after stop {:?}",
        store.table_type(t)
    );
    let mut retry = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&provider],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let i = retry.instance(i.index()).unwrap();
    let t = retry.table_entry(i, "t").unwrap();
    assert_eq!(retry.table_type(t).unwrap().2, 1);
    run(retry.instantiate(&importer, |s, _, n| s.grant_export(i, n))).unwrap();
    assert_eq!(retry.table_type(t).unwrap().2, 4);
}

/// Losing a cancellation between the two host views must not publish a checkpoint.
#[test]
fn stopped_record_capture() {
    use std::sync::Arc;
    const OBJECTS: usize = 11;
    const EXCEPTIONS: usize = 13;

    let host = Local::default();
    let source = wat(include_str!("cases/stopped_record_capture.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let new = store.entry(instance, "new").unwrap();
    for _ in 0..OBJECTS {
        run(store.invoke(new, &[])).unwrap();
    }
    let tag = store.tag_entry(instance, "t").unwrap();
    for _ in 0..EXCEPTIONS {
        run(store.exception(tag, &[willclimb::HostValue::I32(47); 2])).unwrap();
    }
    let mut original = Stream::default();
    let checkpoint = store.snapshot(&mut original).unwrap();
    for len in [OBJECTS, EXCEPTIONS, 2 * OBJECTS, 2 * EXCEPTIONS] {
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        host.faults().cancel_read = Some((len, 0, Arc::clone(&host.cancelled)));
        let error = store.snapshot(&mut Stream::default()).err();
        assert!(host.faults().cancel_read.is_none());
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        assert_eq!(error, Some(SnapshotError::Runtime(Error::Cancelled)));
        assert_eq!(
            store.snapshot(&mut Reader(&original.0)).unwrap(),
            checkpoint
        );
    }
}

/// A restored object keeps its index, but only its new issuer can grant a mutable alias.
#[test]
fn restored_wrapped_import() {
    use willclimb::{HostRef, Step};
    let host = Local::default();
    let bytes = wat(include_str!("cases/restored_import.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let mut builder = run(store.imports(&module)).unwrap();
    builder.immutable(Value::Ref(HostRef::NULL)).unwrap();
    let Step::Instance(i) = run(builder.finish().unwrap().link()).unwrap() else {
        panic!("instance")
    };
    let (checkpoint, stream) = snapshot(&store);
    let mut copy = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let j = copy.instance(i.index()).unwrap();
    let Value::Ref(old) = store
        .global(store.global_entry(i, "cell").unwrap())
        .unwrap()
    else {
        panic!("object")
    };
    let Value::Ref(current) = copy.global(copy.global_entry(j, "cell").unwrap()).unwrap() else {
        panic!("object")
    };
    assert_eq!(old.raw(), current.raw());
    let live = copy.live();
    {
        let mut abandoned = run(copy.imports(&module)).unwrap();
        abandoned.wrapped(current.as_eq().unwrap()).unwrap();
    }
    assert_eq!(copy.live(), live);
    let mut builder = run(copy.imports(&module)).unwrap();
    assert_eq!(builder.wrapped(old.as_eq().unwrap()), Err(Error::Argument));
    builder.wrapped(current.as_eq().unwrap()).unwrap();
    let Step::Instance(client) = run(builder.finish().unwrap().link()).unwrap() else {
        panic!("instance")
    };
    call(&mut copy, client, "edit", &[]).unwrap();
    assert_eq!(call(&mut store, i, "load", &[]).unwrap(), [Value::I32(7)]);
    assert_eq!(call(&mut copy, j, "load", &[]).unwrap(), [Value::I32(99)]);
}

/// An unfinished table write must not retain the unused externref wrapper.
#[test]
fn interrupted_table_wrapper() {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};
    use willclimb_engine::{BridgeValue, TableWrite, bridge_table_write, bridge_unwrap};

    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_payload_read.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    for cancel in [false, true] {
        let mut policy = Policy::default();
        policy.set(Resource::Fuel, Limit::Finite(saved.fuel));
        let mut store = run(Store::restore(
            &host,
            policy,
            &saved,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
        .unwrap();
        let table = store.table_entry(store.instance(0).unwrap(), "t").unwrap();
        let reference = EqRef::I31(willclimb::I31::from_i32(77));
        {
            let mut cx = Context::from_waker(Waker::noop());
            let mut write = pin!(bridge_table_write(
                &mut store,
                table,
                TableWrite::Grow(1),
                BridgeValue::Wrap(reference)
            ));
            assert!(write.as_mut().poll(&mut cx).is_pending());
            if cancel {
                host.pump.request().unwrap().grant_minimum().unwrap();
                host.cancelled.store(true, SeqCst);
                assert_eq!(
                    write.as_mut().poll(&mut cx),
                    Poll::Ready(Err(Error::Cancelled))
                );
                host.cancelled.store(false, SeqCst);
            }
        }
        let mut pending = Stream::default();
        let stamp = store.snapshot(&mut pending).unwrap();
        assert_eq!(stamp.bytes, saved.bytes);
        assert_eq!(stamp.fuel, saved.fuel);
        assert_eq!(stamp.memory, saved.memory + size_of::<EqRef>());
        let mut store = run(Store::restore(
            &host,
            Policy::default(),
            &stamp,
            &[&module],
            &mut Reader(&pending.0),
            |_, _, _, _| None,
        ))
        .unwrap();
        let table = store.table_entry(store.instance(0).unwrap(), "t").unwrap();
        assert_eq!(store.table_type(table).unwrap().2, 7);
        let fresh = EqRef::I31(willclimb::I31::from_i32(78));
        {
            let mut retry = pin!(bridge_table_write(
                &mut store,
                table,
                TableWrite::Set(0),
                BridgeValue::Wrap(fresh),
            ));
            let mut cx = Context::from_waker(Waker::noop());
            let mut result = retry.as_mut().poll(&mut cx);
            if result.is_pending() {
                host.pump.request().unwrap().grant_minimum().unwrap();
                result = retry.as_mut().poll(&mut cx);
            }
            assert_eq!(result, Poll::Ready(Ok(None)));
        }
        assert_eq!(bridge_unwrap(&store, willclimb::WrappedId(0)), Ok(fresh));
        assert_eq!(store.live(), stamp.memory);
    }
}

/// The reserved slot survives a stopped assignment, but its unused value
/// must never be part of the live wrapper registry or the snapshot.
#[test]
fn interrupted_global_wrapper() {
    use std::pin::pin;
    use std::task::{Context, Waker};
    use willclimb_engine::{BridgeValue, bridge_global_set, bridge_unwrap};

    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_value_loans.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(saved.fuel));
    let mut store = run(Store::restore(
        &host,
        policy,
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let global = store.global_entry(store.instance(0).unwrap(), "g").unwrap();
    let old = store.global(global).unwrap();
    {
        let value = EqRef::I31(willclimb::I31::from_i32(77));
        let mut write = pin!(bridge_global_set(
            &mut store,
            global,
            BridgeValue::Wrap(value)
        ));
        assert!(
            write
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    assert_eq!(store.global(global).unwrap(), old);
    assert_eq!(
        bridge_unwrap(&store, willclimb::WrappedId(0)),
        Err(Error::InvalidState)
    );
    let stamp = store.snapshot(&mut Stream::default()).unwrap();
    assert_eq!(stamp.bytes, saved.bytes);
    assert_eq!(stamp.fuel, saved.fuel);
    assert_eq!(stamp.memory, saved.memory + size_of::<EqRef>());
}

/// Equal array indices in another store or a restored image confer no
/// authority over its packed units. Retry with that store's own handle.
#[test]
fn packed_references() {
    fn chars(store: &Store<'_, Local>) -> willclimb::HostRef<EqRef> {
        let g = store.global_entry(store.instance(0).unwrap(), "g").unwrap();
        let Value::Ref(reference) = store.global(g).unwrap() else {
            panic!("expected an array reference")
        };
        reference.as_eq().unwrap()
    }
    let host = Local::default();
    let bytes = wat(include_str!("cases/packed_references.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut source = Store::new(&host, Policy::default());
    let mut peer = Store::new(&host, Policy::default());
    for store in [&mut source, &mut peer] {
        run(store.instantiate(&module, |_, _, _| None)).unwrap();
    }
    let original = chars(&source);
    let units = [0xd812, 65];
    run(source.write_array16(original, 0, &units)).unwrap();
    let (checkpoint, stream) = snapshot(&source);
    let mut restored = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    for (store, before) in [(&mut peer, [0, 0]), (&mut restored, units)] {
        let local = chars(store);
        assert_eq!(local.raw(), original.raw());
        let spent = store.spent();
        assert_eq!(store.array16(original, 0, 2).err(), Some(Error::Argument));
        assert_eq!(
            run(store.write_array16(original, 0, &[66])),
            Err(Error::Argument)
        );
        assert_eq!(store.spent(), spent);
        assert!(store.array16(local, 0, 2).unwrap().eq(before.map(Ok)));
        run(store.write_array16(local, 1, &[0xdcff])).unwrap();
        assert_eq!(store.spent(), spent + 1);
        assert!(
            store
                .array16(local, 0, 2)
                .unwrap()
                .eq([before[0], 0xdcff].map(Ok))
        );
    }
    assert!(source.array16(original, 0, 2).unwrap().eq(units.map(Ok)));
}

/// A JS module slot cannot rename a linked export after reentry or paired restore.
#[test]
fn bridge_exports_follow_the_linked_instance() {
    use willclimb_engine::BridgeExports;

    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_export_link.wat"));
    let mut retained = None;
    let image = parse(&host, &bytes, Limits::default())
        .unwrap()
        .retain(0, |m| Ok::<_, ()>(&*retained.insert(m)))
        .unwrap();
    let mut alternative = None;
    let wrong = parse(
        &host,
        &wat(include_str!("cases/snapshot_limits.wat")),
        Limits::default(),
    )
    .unwrap()
    .retain(1, |m| Ok::<_, ()>(&*alternative.insert(m)))
    .unwrap();
    let mut original = Store::new(&host, Policy::default());
    let i = run(original.instantiate(image, |_, _, _| None)).unwrap();
    run(original.instantiate(wrong, |_, _, _| None)).unwrap();
    let old = BridgeExports::new(&original, i, 0).unwrap();
    let (cp, stream) = snapshot(&original);
    let mut restored = run(Store::restore(
        &host,
        Policy::permissive(),
        &cp,
        &[image, wrong],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(
        BridgeExports::new(&restored, i, 0).err(),
        Some(Error::Argument)
    );
    assert_eq!(run(old.read(&mut restored, 0)), Err(Error::Argument));
    for store in [&mut original, &mut restored] {
        let i = store.instance(0).unwrap();
        let peer = store.instance(1).unwrap();
        let other = BridgeExports::new(store, peer, 1).unwrap();
        let function = store.export(peer, "f").unwrap();
        assert_eq!(run(other.read(store, 0)), Ok(("f", function)));
        let before = (store.live(), store.spent());
        assert_eq!(
            BridgeExports::new(store, i, 1).err(),
            Some(Error::InvalidState)
        );
        let exports = BridgeExports::new(store, i, 0).unwrap();
        assert_eq!(exports.count(), 1);
        assert_eq!(run(exports.read(store, 1)), Err(Error::Argument));
        assert_eq!((store.live(), store.spent()), before);
        let expected = store.export(i, "t").unwrap();
        assert_eq!(run(exports.read(store, 0)), Ok(("t", expected)));
        assert_eq!((store.live(), store.spent()), (before.0, before.1 + 1));
    }
}

/// A failed or dropped peer publication cannot expose a dangling external
/// key. Restoring the last complete store capture remains possible.
#[test]
fn incomplete_peer_publication() {
    use willclimb_engine::bridge_publish;

    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_value_loans.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let g = store.global_entry(i, "g").unwrap();
    let first = Value::Ref(willclimb::HostRef::external(1));
    run(store.global_set(g, first)).unwrap();
    run(bridge_publish(&mut store, std::future::ready(Ok(())))).unwrap();
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    for dropped in [false, true] {
        let g = store.global_entry(store.instance(0).unwrap(), "g").unwrap();
        run(store.global_set(g, Value::Ref(willclimb::HostRef::external(2)))).unwrap();
        if dropped {
            drop(bridge_publish(&mut store, std::future::pending()));
        } else {
            assert_eq!(
                run(bridge_publish(
                    &mut store,
                    std::future::ready(Err(Error::Allocation))
                )),
                Err(Error::Allocation),
            );
        }
        assert_eq!(store.global(g), Err(Error::InvalidState));
        // A second publication must refuse before polling the peer.
        let mut published = false;
        assert_eq!(
            run(bridge_publish(&mut store, async {
                published = true;
                Ok(())
            })),
            Err(Error::InvalidState),
        );
        assert!(!published);
        let mut refused = Stream::default();
        assert_eq!(
            store.snapshot(&mut refused).err(),
            Some(SnapshotError::Runtime(Error::InvalidState))
        );
        assert!(refused.0.is_empty());
        store = run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
        .unwrap();
        let g = store.global_entry(store.instance(0).unwrap(), "g").unwrap();
        assert_eq!(store.global(g).unwrap(), first);
    }
}

/// If a completed link cannot publish its peer registry, no instance can
/// execute or be captured with unresolved bindings.
#[test]
fn refused_link_publication() {
    let host = Local::default();
    let bytes = wat(include_str!("cases/stopped_value_loans.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let imports = run(store.admit(&module).unwrap().collect())
        .unwrap()
        .finish()
        .unwrap();
    let result = run(willclimb_engine::bridge_link(
        imports,
        std::future::ready(Err(Error::Allocation)),
    ));
    assert!(matches!(result, Err(Error::Allocation)));
    assert_eq!(store.check(), Err(Error::InvalidState));
    let mut stream = Stream::default();
    assert_eq!(
        store.snapshot(&mut stream).err(),
        Some(SnapshotError::Runtime(Error::InvalidState))
    );
    assert!(stream.0.is_empty());
}
