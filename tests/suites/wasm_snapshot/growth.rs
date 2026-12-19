//! Growth interrupted after storage admission must leave a restorable store.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::pin::pin;
use std::sync::atomic::Ordering::SeqCst;
use std::task::{Context, Poll, Waker};

use jillclimb_wasm_host::{Local, Reader, Stream, run, wat};
use willclimb::{
    Error, Growth, HostRef, HostValue, Instance, Limit, Limits, Policy, Resource, Store, parse,
};

const PAGE: usize = 65_536;
const NULL: HostValue = HostValue::Ref(HostRef::NULL);
const MODULE: &str = include_str!("growth_cases/module.wat");

#[derive(Clone, Copy)]
enum Target {
    Memory,
    Table,
}

impl Target {
    async fn grow(self, store: &mut Store<'_, Local>, i: Instance) -> Result<Growth, Error> {
        match self {
            Self::Memory => {
                let m = store.memory_entry(i, "m").unwrap();
                store.memory_grow(m, 1).await
            }
            Self::Table => {
                let t = store.table_entry(i, "t").unwrap();
                store.table_grow(t, 1, NULL).await
            }
        }
    }
}

fn recover(target: Target, cancel: bool) {
    recover_source(MODULE, target, cancel);
}

fn recover_source(source: &str, target: Target, cancel: bool) {
    let host = Local::default();
    let bytes = wat(source);
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut reference = Store::new(&host, Policy::default());
    let i = run(reference.instantiate(&module, |_, _, _| None)).unwrap();
    let original = reference.memory_entry(i, "m").unwrap();
    let original_table = reference.table_entry(i, "t").unwrap();
    let initial = reference.table_get(original_table, 0).unwrap();
    assert_ne!(initial, NULL);
    let mut stream = Stream::default();
    let saved = reference.snapshot(&mut stream).unwrap();
    assert_eq!(run(target.grow(&mut reference, i)), Ok(Growth::Previous(1)));

    // Deny only the last unit of fuel, after the old data's copy charge.
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(reference.spent() - 1));
    let mut store = run(Store::restore(
        &host,
        policy,
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let m = store
        .memory_entry(store.instance(i.index()).unwrap(), "m")
        .unwrap();
    let epoch = store.memory_epoch(m).unwrap();
    let mut cx = Context::from_waker(Waker::noop());
    {
        let i = store.instance(i.index()).unwrap();
        let mut pending = pin!(target.grow(&mut store, i));
        assert!(pending.as_mut().poll(&mut cx).is_pending());
        let ticket = host.pump.request().unwrap();
        if cancel {
            ticket.grant_minimum().unwrap();
            host.cancelled.store(true, SeqCst);
            assert_eq!(pending.poll(&mut cx), Poll::Ready(Err(Error::Cancelled)));
            host.cancelled.store(false, SeqCst);
        }
    }
    assert!(host.pump.request().is_none());
    assert_eq!(store.memory_epoch(m), Ok(epoch));
    assert_eq!(store.memory(m).unwrap().len(), PAGE);
    let i = store.instance(i.index()).unwrap();
    let t = store.table_entry(i, "t").unwrap();
    assert_eq!(store.table_type(t).unwrap().2, 1);

    let mut stream = Stream::default();
    let interrupted = store.snapshot(&mut stream).unwrap();
    let mut restored = run(Store::restore(
        &host,
        Policy::default(),
        &interrupted,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(store.live(), saved.memory);
    let fill = match target {
        Target::Memory => PAGE,
        Target::Table => 1,
    };
    assert_eq!(store.spent(), reference.spent() - fill);
    assert_eq!(restored.live(), store.live());
    assert_eq!(restored.spent(), store.spent());
    assert_eq!(restored.memory(m), Err(Error::Argument));
    let m = restored
        .memory_entry(restored.instance(i.index()).unwrap(), "m")
        .unwrap();
    assert_eq!(restored.memory(m).unwrap()[0], b'A');
    let i = restored.instance(i.index()).unwrap();
    let t = restored.table_entry(i, "t").unwrap();
    let current = restored.table_get(t, 0).unwrap();
    assert_ne!(current, initial);
    assert_eq!(current.map_ref(HostRef::raw), initial.map_ref(HostRef::raw));
    assert_eq!(run(restored.table_set(t, 0, initial)), Err(Error::Argument));
    {
        let i = restored.instance(i.index()).unwrap();
        let mut retry = pin!(target.grow(&mut restored, i));
        assert!(retry.as_mut().poll(&mut cx).is_pending());
        host.pump.request().unwrap().grant_maximum().unwrap();
        assert_eq!(retry.poll(&mut cx), Poll::Ready(Ok(Growth::Previous(1))));
    }
    assert_eq!(restored.live(), reference.live());
    assert_eq!(restored.memory(m), reference.memory(original));
    assert_eq!(restored.table_get(t, 0), Ok(current));
    assert_eq!(
        restored.table_get(t, 1),
        reference.table_get(original_table, 1)
    );
    assert_eq!(
        restored.spent() - interrupted.fuel,
        reference.spent() - saved.fuel
    );
}

/// Dropping a parked memory growth preserves the epoch, data and checkpoint.
#[test]
fn abandon_memory() {
    recover(Target::Memory, false);
}

/// A grant racing cancellation cannot leave memory growth half committed.
#[test]
fn cancel_memory() {
    recover(Target::Memory, true);
}

/// Dropping a parked table growth preserves references and checkpoint.
#[test]
fn abandon_table() {
    recover(Target::Table, false);
}

/// A grant racing cancellation cannot leave table growth half committed.
#[test]
fn cancel_table() {
    recover(Target::Table, true);
}

/// A refused allocation charges only the old extent. With insufficient
/// fill fuel the host must still be able to refuse without a fuel wait.
#[test]
fn refused_growth_spends_no_fill_fuel() {
    let host = Local {
        capacity_bytes: PAGE,
        ..Local::default()
    };
    let bytes = wat(MODULE);
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let m = store.memory_entry(i, "m").unwrap();
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    let refused = saved.fuel + 1 + PAGE;
    for fuel in [refused, refused + PAGE] {
        let mut policy = Policy::default();
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut copy = run(Store::restore(
            &host,
            policy,
            &saved,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
        .unwrap();
        let local = copy
            .memory_entry(copy.instance(i.index()).unwrap(), "m")
            .unwrap();
        let epoch = copy.memory_epoch(local).unwrap();
        assert_eq!(run(copy.memory_grow(local, 1)), Ok(Growth::Refused));
        assert_eq!(copy.memory_epoch(local), Ok(epoch));
        assert_eq!(copy.spent(), refused);
        assert_eq!(copy.live(), saved.memory);
        assert_eq!(copy.memory(local), store.memory(m));
    }
}

#[test]
fn interrupted_exception_keeps_paid_cells_without_publishing_a_row() {
    let host = Local::default();
    let bytes = wat(include_str!(
        "growth_cases/interrupted_exception_keeps_paid_cells_without_publishing_a_row.wat"
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut reference = Store::new(&host, Policy::default());
    let i = run(reference.instantiate(&module, |_, _, _| None)).unwrap();
    let tag = reference.tag_entry(i, "t").unwrap();
    let first = run(reference.exception(tag, &[HostValue::I32(1)])).unwrap();
    let mut stream = Stream::default();
    let saved = reference.snapshot(&mut stream).unwrap();
    let payload = [HostValue::I32(2)];
    let second = run(reference.exception(tag, &payload)).unwrap();

    // Deny the last unit, the copy charge for the existing exception row.
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(reference.spent() - 1));
    let mut store = run(Store::restore(
        &host,
        policy,
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let i = store.instance(i.index()).unwrap();
    let entry = store.tag_entry(i, "t").unwrap();
    {
        let mut pending = pin!(store.exception(entry, &payload));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(pending.as_mut().poll(&mut cx).is_pending());
        assert!(host.pump.request().is_some());
    }
    assert!(host.pump.request().is_none());
    assert_eq!(store.spent(), reference.spent() - 1);
    assert_eq!(store.live(), saved.memory + size_of::<willclimb::Value>());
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
    assert_eq!(restored.live(), store.live());
    assert_eq!(restored.spent(), store.spent());
    let old = restored.restored_exception(first.id()).unwrap();
    assert_eq!(
        restored.exception_payload(old).unwrap().1.get(0),
        Some(HostValue::I32(1))
    );
    assert_eq!(
        restored.restored_exception(second.id()),
        Err(Error::Argument)
    );
    assert_eq!(
        run(restored.exception(entry, &payload)),
        Err(Error::Argument)
    );
    assert_eq!(restored.spent(), store.spent());
    let i = restored.instance(i.index()).unwrap();
    let tag = restored.tag_entry(i, "t").unwrap();
    let retry = {
        let mut pending = pin!(restored.exception(tag, &payload));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(pending.as_mut().poll(&mut cx).is_pending());
        host.pump.request().unwrap().grant_maximum().unwrap();
        let Poll::Ready(result) = pending.poll(&mut cx) else {
            panic!("exception retry suspended after grant")
        };
        result.unwrap()
    };
    // The paid payload capacity saves one copy charge on retry.
    assert_eq!(restored.spent() - store.spent(), 3);
    assert_eq!(retry.id(), second.id());
    assert_eq!(
        restored.exception_payload(retry).unwrap().1.get(0),
        Some(payload[0])
    );
    assert_eq!(restored.live(), reference.live());
}

/// A larger memory needs a growth epoch and enough saved fuel to cover
/// every defined byte, including the initial bytes of other memories.
#[test]
fn restored_sizes_and_epochs_share_one_fuel_bound() {
    use jillclimb_wasm_host::Saved;
    use willclimb::{Checkpoint, SnapshotError};
    let host = Local::default();
    let bytes = wat(include_str!(
        "growth_cases/restored_sizes_and_epochs_share_one_fuel_bound.wat"
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let entry = store.memory_entry(i, "a").unwrap();
    assert_eq!(run(store.memory_grow(entry, 1)), Ok(Growth::Previous(0)));
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    let restore = |saved: &Checkpoint, stream: &Stream| {
        run(Store::restore(
            &host,
            Policy::default(),
            saved,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
    };
    let pos = stream
        .0
        .iter()
        .position(|r| matches!(r, Saved::Bytes(b) if b.len() == PAGE))
        .unwrap()
        - 1;
    assert_eq!(stream.0[pos], Saved::Count(1));
    stream.0[pos] = Saved::Count(0);
    let missing_growth = restore(&saved, &stream).err();
    stream.0[pos] = Saved::Count(1);
    let mut parts = saved.clone().into_parts();
    parts.fuel = PAGE * 2;
    let short = Checkpoint::from_trusted_parts(parts).unwrap();
    let missing_fuel = restore(&short, &stream).err();
    assert_eq!(
        [missing_growth, missing_fuel],
        [Some(SnapshotError::Identity); 2]
    );
    let restored = restore(&saved, &stream).unwrap();
    assert_eq!(restored.live(), store.live());
    assert_eq!(restored.spent(), store.spent());
    let i = restored.instance(i.index()).unwrap();
    let entry = restored.memory_entry(i, "a").unwrap();
    assert_eq!(restored.memory_epoch(entry), Ok(1));
    assert_eq!(restored.memory(entry).unwrap().len(), PAGE);
}

/// Even zero-page growth consumes fuel. A codec cannot reset that budget
/// at each memory or exhaust the epoch while the store can still execute.
#[test]
fn memory_epochs_share_the_saved_fuel_bound() {
    use jillclimb_wasm_host::Saved;
    let host = Local::default();
    let bytes = wat(include_str!(
        "growth_cases/memory_epochs_share_the_saved_fuel_bound.wat"
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut reference = Store::new(&host, Policy::default());
    let i = run(reference.instantiate(&module, |_, _, _| None)).unwrap();
    for name in ["a", "b"] {
        let entry = reference.memory_entry(i, name).unwrap();
        assert_eq!(
            run(reference.memory_grow(entry, 0)),
            Ok(Growth::Previous(1))
        );
    }
    let mut stream = Stream::default();
    let saved = reference.snapshot(&mut stream).unwrap();
    let pos = stream
        .0
        .iter()
        .position(|r| matches!(r,Saved::Bytes(b) if b.len()==PAGE))
        .unwrap()
        - 1;
    assert_eq!(stream.0[pos], Saved::Count(1));
    for n in [usize::MAX, saved.fuel] {
        stream.0[pos] = Saved::Count(n);
        let result = run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ));
        assert_eq!(result.err(), Some(willclimb::SnapshotError::Identity));
    }
    stream.0[pos] = Saved::Count(1);
    let mut restored = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(restored.spent(), reference.spent());
    assert_eq!(restored.live(), reference.live());
    let i = restored.instance(i.index()).unwrap();
    for name in ["a", "b"] {
        let entry = restored.memory_entry(i, name).unwrap();
        assert_eq!(restored.memory_epoch(entry), Ok(1));
        assert_eq!(run(restored.memory_grow(entry, 0)), Ok(Growth::Previous(1)));
        assert_eq!(restored.memory_epoch(entry), Ok(2));
    }
}

/// A grown memory cannot return to the generation of its initial JS mirror.
#[test]
fn grown_memory_requires_an_advanced_epoch() {
    use jillclimb_wasm_host::Saved;
    let host = Local::default();
    let module = parse(&host, &wat(MODULE), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    assert_eq!(
        run(Target::Memory.grow(&mut store, i)),
        Ok(Growth::Previous(1))
    );
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    let pos = stream
        .0
        .iter()
        .position(|v| matches!(v,Saved::Bytes(b) if b.len()==2*PAGE))
        .unwrap()
        - 1;
    assert_eq!(stream.0[pos], Saved::Count(1));
    stream.0[pos] = Saved::Count(0);
    assert!(matches!(
        run(Store::restore(
            &host,
            Policy::default(),
            &saved,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None
        )),
        Err(willclimb::SnapshotError::Identity)
    ));
}

// Initially empty memories and tables belong to the receiving payer after restore.
#[test]
fn first_growth_after_restore() {
    let host = Local::default();
    let bytes = wat(include_str!("growth_cases/first_growth_after_restore.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut original = Store::new(&host, Policy::default());
    let i = run(original.instantiate(&module, |_, _, _| None)).unwrap();
    let mut stream = Stream::default();
    let saved = original.snapshot(&mut stream).unwrap();
    let mut restored = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    let index = i.index();
    for target in [Target::Memory, Target::Table] {
        for store in [&mut original, &mut restored] {
            let instance = store.instance(index).unwrap();
            assert_eq!(run(target.grow(store, instance)), Ok(Growth::Previous(0)));
        }
        assert_eq!(original.live(), restored.live());
        assert_eq!(original.spent(), restored.spent());
    }
}

// Neither a borrowed suffix nor a replacement can publish a cancelled
// growth. Spent work survives, but the checkpoint and epoch stay usable.
#[test]
fn cancel_growth_view() {
    let host = Local::default();
    let bytes = wat(MODULE);
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut reference = Store::new(&host, Policy::default());
    let i = run(reference.instantiate(&module, |_, _, _| None)).unwrap();
    let mut stream = Stream::default();
    let saved = reference.snapshot(&mut stream).unwrap();
    assert_eq!(
        run(Target::Memory.grow(&mut reference, i)),
        Ok(Growth::Previous(1))
    );

    for park in [false, true] {
        let mut policy = Policy::default();
        if park {
            policy.set(Resource::Fuel, Limit::Finite(reference.spent() - 1));
        }
        let mut store = run(Store::restore(
            &host,
            policy,
            &saved,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
        .unwrap();
        let entry = store
            .memory_entry(store.instance(i.index()).unwrap(), "m")
            .unwrap();
        let epoch = store.memory_epoch(entry).unwrap();
        let signal = std::sync::Arc::clone(&host.cancelled);
        if park {
            // A replacement needs a writer to copy the prefix.
            host.faults().cancel_write = Some((PAGE * 2, signal));
        } else {
            // In-place growth only reads the accepted suffix's extent.
            host.faults().cancel_read = Some((PAGE * 2, 0, signal));
        }
        {
            let mut cx = Context::from_waker(Waker::noop());
            let mut pending = pin!(store.memory_grow(entry, 1));
            if park {
                assert!(pending.as_mut().poll(&mut cx).is_pending());
                host.pump.request().unwrap().grant_maximum().unwrap();
            }
            assert_eq!(pending.poll(&mut cx), Poll::Ready(Err(Error::Cancelled)));
        }
        assert!(host.cancelled.swap(false, SeqCst));
        assert_eq!(store.memory_epoch(entry), Ok(epoch));
        assert_eq!(store.memory(entry).unwrap().len(), PAGE);
        assert_eq!(store.memory(entry).unwrap()[0], b'A');
        assert_eq!(store.spent(), reference.spent());
        assert_eq!(store.live(), saved.memory);
        let mut after = Stream::default();
        let checkpoint = store.snapshot(&mut after).unwrap();
        let mut retry = run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(&after.0),
            |_, _, _, _| None,
        ))
        .unwrap();
        let instance = retry.instance(i.index()).unwrap();
        // A redundant writer on the successful retry would swap live bytes.
        host.faults().next = Some(jillclimb_wasm_host::Damage::SwapFirst);
        assert_eq!(
            run(Target::Memory.grow(&mut retry, instance)),
            Ok(Growth::Previous(1))
        );
        let grown = retry.memory_entry(instance, "m").unwrap();
        assert_eq!(&retry.memory(grown).unwrap()[..2], &[b'A', 0]);
        assert_eq!(
            host.faults().next.take(),
            Some(jillclimb_wasm_host::Damage::SwapFirst)
        );
    }
}

/// Both kinds of initialized storage and the growth itself paid fuel.
#[test]
fn restored_tables_share_the_memory_fuel_floor() {
    let host = Local::default();
    let bytes = wat(include_str!(
        "growth_cases/restored_tables_share_the_memory_fuel_floor.wat"
    ));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let table = store.table_entry(i, "t").unwrap();
    assert_eq!(
        run(store.table_grow(table, 2, NULL)),
        Ok(Growth::Previous(0))
    );
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    let mut parts = saved.clone().into_parts();
    parts.fuel = PAGE + 4;
    let short = willclimb::Checkpoint::from_trusted_parts(parts).unwrap();
    let restore = |saved: &_| {
        run(Store::restore(
            &host,
            Policy::default(),
            saved,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
    };
    assert_eq!(
        restore(&short).err(),
        Some(willclimb::SnapshotError::Identity)
    );
    let restored = restore(&saved).unwrap();
    assert_eq!(restored.spent(), store.spent());
    assert_eq!(restored.live(), store.live());
}

/// A larger block also paid for its original prefix on its first growth.
#[test]
fn restored_growth_accounts_for_both_original_prefixes() {
    use jillclimb_wasm_host::Saved;
    let host = Local::default();
    let module = parse(&host, &wat(MODULE), Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    for target in [Target::Memory, Target::Table] {
        assert_eq!(run(target.grow(&mut store, i)), Ok(Growth::Previous(1)));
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
    let pos = changed
        .iter()
        .position(|r| matches!(r, Saved::Bytes(bytes) if bytes.len() == 2 * PAGE))
        .unwrap();
    // Two pages, two cells, one table growth, one old page and one old cell.
    // Omitting either prefix admits this impossible extra memory growth.
    changed[pos - 1] = Saved::Count(saved.fuel - (3 * PAGE + 4) + 1);
    assert_eq!(
        restore(&changed).err(),
        Some(willclimb::SnapshotError::Identity)
    );
    let restored = restore(&stream.0).unwrap();
    assert_eq!(
        (restored.live(), restored.spent()),
        (store.live(), store.spent())
    );
}

/// Moving one slot between tables preserves storage and wire size, but
/// the unchanged checkpoint cannot have funded growth of the larger table.
#[test]
fn reject_impossible_table_transfer() {
    use jillclimb_wasm_host::Saved;
    use willclimb::SnapshotError;
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!(
            "growth_cases/reject_impossible_table_transfer.wat"
        )),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let b = store.table_entry(i, "b").unwrap();
    assert_eq!(
        run(store.table_grow(b, 1, NULL)).unwrap(),
        Growth::Previous(0)
    );
    let mut rows = Stream::default();
    let checkpoint = store.snapshot(&mut rows).unwrap();
    // The claimed growth paid 129 cells, the old 128 and one invocation.
    assert!(checkpoint.fuel < 258);
    let mut damaged = rows.0.clone();
    let a = damaged
        .iter()
        .position(|r| *r == Saved::Count(128))
        .unwrap();
    let b = a + 129;
    assert_eq!(damaged[b], Saved::Count(1));
    damaged[a] = Saved::Count(129);
    damaged[b] = Saved::Count(0);
    damaged.swap(b, b + 1);
    let restore = |s: &[Saved]| {
        run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(s),
            |_, _, _, _| None,
        ))
    };
    let sizes = |mut copy: Store<'_, Local>| {
        assert_eq!((copy.live(), copy.spent()), (store.live(), store.spent()));
        let entry = copy.entry(copy.instance(0).unwrap(), "sizes").unwrap();
        run(copy.invoke(entry, &[]))
            .unwrap()
            .iter()
            .collect::<Vec<_>>()
    };
    assert_eq!(
        sizes(restore(&rows.0).unwrap()),
        [HostValue::I32(128), HostValue::I32(1)]
    );
    assert_eq!(restore(&damaged).map(sizes), Err(SnapshotError::Identity));
}

/// A large address-space ceiling must not prevent small growth or its recovery.
#[test]
fn abandon_wide_growth() {
    let source = include_str!("growth_cases/abandon_wide_growth.wat");
    for target in [Target::Memory, Target::Table] {
        recover_source(source, target, false);
    }
}

/// Oversized grow operands return refusal in the guest width and consume all inputs.
#[test]
fn oversized_guest_growth() {
    let host = Local::default();
    let bytes = wat(include_str!("growth_cases/oversized_guest_growth.wat"));
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let entry = store.entry(i, "try").unwrap();
    let results = run(store.invoke(entry, &[])).unwrap();
    assert_eq!(
        results.iter().collect::<Vec<_>>(),
        [-1, -1, 1, 1].map(HostValue::I64)
    );
}

/// Cancellation while lending the memory row survives a delta that overflows.
#[test]
fn cancel_overflowing_growth() {
    let host = Local::default();
    let bytes = wat(MODULE);
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let m = store.memory_entry(i, "m").unwrap();
    let before = (store.spent(), store.live(), store.memory_epoch(m).unwrap());
    host.faults().cancel_write = Some((1, std::sync::Arc::clone(&host.cancelled)));
    let result = run(store.memory_grow(m, usize::MAX));
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(result, Err(Error::Cancelled));
    assert_eq!(store.spent(), before.0 + 1);
    assert_eq!(store.live(), before.1);
    assert_eq!(store.memory_epoch(m), Ok(before.2));
    assert_eq!(run(store.memory_grow(m, usize::MAX)), Ok(Growth::Refused));
    assert_eq!(run(store.memory_grow(m, 1)), Ok(Growth::Previous(1)));
}

/// A retiring host allocation cannot unwind between the new extent and
/// its charge or epoch. Restore the committed growth without replaying it.
#[cfg(panic = "unwind")]
#[test]
fn retirement_unwind() {
    let host = Local::default();
    let bytes = wat(MODULE);
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let m = store.memory_entry(i, "m").unwrap();
    let epoch = store.memory_epoch(m).unwrap();
    let live = store.live();
    let spent = store.spent();
    let address = store.memory(m).unwrap().as_ptr().addr();
    host.tracking.retire.store(address, SeqCst);
    let result =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || run(store.memory_grow(m, 1)),
        ));
    host.tracking.retire.store(0, SeqCst);
    result.unwrap_err();
    assert_eq!(store.memory_epoch(m), Ok(epoch + 1));
    assert_eq!(store.live(), live + PAGE);
    assert_eq!(store.spent(), spent + 1 + PAGE * 2);
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    let copy = run(Store::restore(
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
    let restored = copy
        .memory_entry(copy.instance(i.index()).unwrap(), "m")
        .unwrap();
    assert_eq!(copy.memory_epoch(restored), Ok(epoch + 1));
    let data = copy.memory(restored).unwrap();
    assert_eq!(data.len(), PAGE * 2);
    assert_eq!(data[0], b'A');
    assert!(data[PAGE..].iter().all(|&b| b == 0));
}

/// Growing a live table cannot redirect a saved indirect call to its neighbor.
#[test]
fn growth_keeps_table_dispatch() {
    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("growth_cases/growth_keeps_table_dispatch.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    host.faults().next = Some(jillclimb_wasm_host::Damage::SwapFirst);
    assert_eq!(
        run(Target::Table.grow(&mut store, i)),
        Ok(Growth::Previous(2))
    );
    let unused = host.faults().next.take();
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
    let read = restored
        .entry(restored.instance(i.index()).unwrap(), "read")
        .unwrap();
    let value = run(restored.invoke(read, &[])).unwrap().iter().next();
    assert_eq!(value, Some(willclimb::Value::I32(42)));
    assert!(unused.is_some());
}

/// A host cannot seed new memory or table cells with a copy of the prefix.
#[test]
fn growth_owns_the_initializer() {
    let host = Local::default();
    let bytes = wat(MODULE);
    let module = parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    for target in [Target::Memory, Target::Table] {
        host.faults().next = Some(jillclimb_wasm_host::Damage::RepeatFirst);
        assert_eq!(run(target.grow(&mut store, i)), Ok(Growth::Previous(1)));
        assert_eq!(host.faults().next, None);
    }
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    let restored = run(Store::restore(
        &host,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(restored.spent(), store.spent());
    assert_eq!(restored.live(), store.live());
    for state in [&store, &restored] {
        let i = state.instance(i.index()).unwrap();
        let t = state.table_entry(i, "t").unwrap();
        let m = state.memory_entry(i, "m").unwrap();
        let data = state.memory(m).unwrap();
        assert_ne!(state.table_get(t, 0).unwrap(), NULL);
        assert_eq!(data[0], b'A');
        assert_eq!((state.table_get(t, 1).unwrap(), data[PAGE]), (NULL, 0));
        assert!(data[PAGE..].iter().all(|&byte| byte == 0));
    }
}
