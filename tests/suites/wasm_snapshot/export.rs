//! Host refusal during a store record invalidates this attempt only.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_wasm_host::{Local, Reader, Saved, Stream};
use willclimb::{Error, Policy, Record, SnapshotError, SnapshotWriter};
use willclimb_snapshot::{
    Checkpoint, Input, MemoryBounds, Output, SNAPSHOT_VERSION, Segment, TableBounds,
};
use willclimb_task::Task;

struct RefuseSecond(usize);

impl SnapshotWriter for RefuseSecond {
    fn write(&mut self, record: Record<'_>) -> Result<(), SnapshotError> {
        self.0 += 1;
        if self.0 == 2 {
            return Err(Error::Overflow.into());
        }
        assert_eq!(
            record,
            Record::Count(usize::try_from(SNAPSHOT_VERSION).unwrap())
        );
        Ok(())
    }
}

fn one_count(host: &Local) -> (Checkpoint, Stream) {
    let task = Task::new(host, Policy::default());
    let mut stream = Stream::default();
    let mut out = Output::new(&task, &mut stream).unwrap();
    out.count(42).unwrap();
    (out.finish().unwrap(), stream)
}

/// Discarding a codec error cannot revive the writer or publish its
/// extent. A new attempt on the same task starts at the header.
#[test]
fn refusal_invalidates_checkpoint() {
    let host = Local::default();
    let task = Task::new(&host, Policy::default());
    let mut writer = RefuseSecond(0);
    let mut out = Output::new(&task, &mut writer).unwrap();
    assert_eq!(out.count(0), Err(Error::Overflow.into()));
    assert_eq!(out.count(1), Err(SnapshotError::Identity));
    assert_eq!(out.finish(), Err(SnapshotError::Identity));
    assert_eq!(writer.0, 2);
    let checkpoint = Output::new(&task, &mut writer).unwrap().finish().unwrap();
    assert_eq!(checkpoint.version, SNAPSHOT_VERSION);
    assert_eq!(checkpoint.bytes, Record::Count(0).width().unwrap());
    assert_eq!(checkpoint.fuel, task.spent());
    assert_eq!(checkpoint.memory, task.live());
}

/// A refused oversized record has already advanced the host cursor. It
/// must never disappear from accounting when the next count happens to fit.
#[test]
fn malformed_input_stays_failed() {
    let host = Local::default();
    let (saved, good) = one_count(&host);
    let mut stream = good.0.clone();
    stream.insert(1, Saved::Bytes(vec![1]));
    let mut reader = Reader(&stream);
    let (mut input, _) = Input::new(&host, &mut reader, &saved, Policy::default()).unwrap();
    assert_eq!(input.bytes(), Err(SnapshotError::Identity));
    assert_eq!(input.count(), Err(SnapshotError::Identity));
    assert_eq!(input.end(), Err(SnapshotError::Identity));
    assert_eq!(reader.0.len(), 1);

    assert!(matches!(
        Input::new(&host, &mut reader, &saved, Policy::default()),
        Err(SnapshotError::Version)
    ));
    let mut reader = Reader(&good.0);
    let (mut input, _) = Input::new(&host, &mut reader, &saved, Policy::default()).unwrap();
    assert_eq!(input.count(), Ok(42));
    input.end().unwrap();
}

/// Even a wrong-kind record that consumes exactly the saved extent
/// invalidates this restore attempt.
#[test]
fn wrong_kind_stays_failed() {
    let host = Local::default();
    let (saved, stream) = one_count(&host);
    let mut reader = Reader(&stream.0);
    let (mut input, _) = Input::new(&host, &mut reader, &saved, Policy::default()).unwrap();
    assert_eq!(input.bytes(), Err(SnapshotError::Identity));
    assert_eq!(input.end(), Err(SnapshotError::Identity));
}

/// Even abandoning an empty table must not certify a complete checkpoint.
#[test]
fn abandoned_table_retires_reader() {
    let bounds = TableBounds::new(false, 0, None).unwrap();
    let host = Local::default();
    let task = Task::new(&host, Policy::default());
    let mut stream = Stream::default();
    let mut out = Output::new(&task, &mut stream).unwrap();
    out.count(0).unwrap();
    let saved = out.finish().unwrap();
    let mut reader = Reader(&stream.0);
    let (mut input, mut task) = Input::new(&host, &mut reader, &saved, Policy::default()).unwrap();
    assert_eq!(input.table(&mut task, bounds).unwrap().count(), 0);
    assert_eq!(input.end(), Err(SnapshotError::Identity));
}

/// Even an empty payload needs a commit. Finishing early or reading
/// malformed fields must not expose any further records.
#[test]
fn payload_requires_every_declared_field() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    jillclimb_wasm_host::run(task.charge(1)).unwrap();
    let mut stream = Stream::default();
    let mut out = Output::new(&task, &mut stream).unwrap();
    out.put(Record::Value(willclimb::Value::I32(7))).unwrap();
    let saved = out.finish().unwrap();
    for len in [0, 1, usize::MAX] {
        let mut reader = Reader(&stream.0);
        let (mut input, _) = Input::new(&host, &mut reader, &saved, Policy::default()).unwrap();
        match len {
            0 => {
                let _abandoned = input.payload(0).unwrap();
            }
            1 => assert_eq!(
                input.payload(1).unwrap().finish(),
                Err(SnapshotError::Identity)
            ),
            _ => assert!(input.payload(len).is_err()),
        }
        assert_eq!(input.end(), Err(SnapshotError::Identity));
        assert_eq!(reader.0.len(), 1);
    }
    stream.0[1] = Saved::Count(7);
    let mut reader = Reader(&stream.0);
    let (mut input, _) = Input::new(&host, &mut reader, &saved, Policy::default()).unwrap();
    let mut payload = input.payload(1).unwrap();
    assert_eq!(payload.value(), Err(SnapshotError::Identity));
    assert_eq!(payload.finish(), Err(SnapshotError::Identity));
    assert_eq!(input.end(), Err(SnapshotError::Identity));
}

/// A peer cannot pay for rows absent from the saved live extent, even
/// on the same host. A rejected payer must leave the count unread.
#[test]
fn table_borrows_its_original_verification_ledger() {
    use jillclimb_wasm_host::run;
    use willclimb::{Limit, Resource, Value};
    use willclimb_task::List;

    let bounds = TableBounds::new(false, 1, None).unwrap();
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    run(task.charge(1)).unwrap();
    let mut stream = Stream::default();
    let mut out = Output::new(&task, &mut stream).unwrap();
    out.count(1).unwrap();
    out.put(Record::Value(Value::Ref(willclimb::Reference::Null)))
        .unwrap();
    let empty = out.finish().unwrap();
    let mut slots = List::<_, Value>::new(&host);
    run(slots.reserve(&mut task, 1)).unwrap();
    let mut parts = empty.clone().into_parts();
    parts.memory = task.live();
    let saved = Checkpoint::from_trusted_parts(parts).unwrap();
    let mut reader = Reader(&stream.0);
    let (mut input, mut owner) = Input::new(&host, &mut reader, &saved, Policy::default()).unwrap();
    let mut other = Reader(&stream.0);
    let mut policy = Policy::default();
    policy.set(Resource::MemoryBytes, Limit::Finite(0));
    let (mut short, mut peer) = Input::new(&host, &mut other, &empty, policy).unwrap();
    let invalid = Some(SnapshotError::from(Error::InvalidState));
    let mut replay = Reader(&stream.0);
    let (_, mut twin) = Input::new(&host, &mut replay, &saved, Policy::default()).unwrap();
    assert_eq!(input.table(&mut twin, bounds).err(), invalid);
    assert_eq!(twin.live(), 0);
    assert_eq!(short.table(&mut owner, bounds).err(), invalid);
    assert_eq!(task.restore_account().err(), Some(Error::InvalidState));
    assert_eq!(short.table(&mut task, bounds).err(), invalid);
    peer.end_restore().unwrap();
    assert_eq!(short.table(&mut peer, bounds).err(), invalid);
    assert_eq!(input.table(&mut peer, bounds).err(), invalid);
    assert_eq!(owner.live(), 0);
    assert_eq!(task.live(), saved.memory);
    assert_eq!(short.count().unwrap(), 1);
    let _table = run(input.table(&mut owner, bounds).unwrap().restore()).unwrap();
    assert_eq!(owner.live(), saved.memory);
    input.end().unwrap();
    owner.end_restore().unwrap();
}

/// A table can fit the saved fuel but not the remaining stream. Neither
/// a short stream nor an overflowing width can authorize a reservation.
#[test]
fn table_needs_space_for_every_value() {
    let host = Local::default();
    for count in [1, usize::MAX] {
        let bounds = TableBounds::new(true, u64::try_from(count).unwrap(), None).unwrap();
        let mut task = Task::new(&host, Policy::permissive());
        jillclimb_wasm_host::run(task.charge(count)).unwrap();
        let mut stream = Stream::default();
        let mut out = Output::new(&task, &mut stream).unwrap();
        out.count(count).unwrap();
        let saved = out.finish().unwrap();
        let mut reader = Reader(&stream.0);
        let (mut input, mut payer) =
            Input::new(&host, &mut reader, &saved, Policy::permissive()).unwrap();
        assert_eq!(
            input.table(&mut payer, bounds).err(),
            Some(SnapshotError::Identity)
        );
        assert_eq!(input.end(), Err(SnapshotError::Identity));
    }
}

/// The trusted count, position mask and run flag must agree before decoding.
#[test]
fn inconsistent_segment_header() {
    let host = Local::default();
    let task = Task::new(&host, Policy::default());
    let mut stream = Stream::default();
    let saved = Output::new(&task, &mut stream).unwrap().finish().unwrap();
    for (count, mask, separated) in [
        (0, 1, false),
        (0, 0, true),
        (1, 1, true),
        (1, 0, false),
        (2, 0, true),
        (3, 0, false),
    ] {
        let mut parts = saved.clone().into_parts();
        parts.unretired = count;
        parts.segment_positions = mask;
        parts.scattered = separated;
        assert_eq!(
            Checkpoint::from_trusted_parts(parts),
            Err(SnapshotError::Identity)
        );
    }
}

/// A misplaced live segment retires the decoder before the next count.
#[test]
fn misplaced_segment() {
    let host = Local::default();
    let bytes = jillclimb_wasm_host::wat(include_str!("export_cases/misplaced_segment.wat"));
    let module = willclimb::parse(&host, &bytes, willclimb::Limits::default()).unwrap();
    let metadata = module.metadata().unwrap();
    let data = &metadata.view().data[0];
    let task = Task::new(&host, Policy::default());
    let mut stream = Stream::default();
    let mut out = Output::new(&task, &mut stream).unwrap();
    out.segment(Segment::Data(data), true).unwrap();
    // Empty declarations preserve the bitmap positions of later survivors.
    let empty = &metadata.view().data[1];
    out.segment(Segment::Data(empty), false).unwrap();
    out.segment(Segment::Data(data), false).unwrap();
    let saved = out.finish().unwrap();
    assert_eq!(saved.segment_positions, 2);
    stream.0.swap(1, 3);
    let mut reader = Reader(&stream.0);
    let (mut input, _) = Input::new(&host, &mut reader, &saved, Policy::default()).unwrap();
    assert_eq!(
        input.dropped(Segment::Data(data)),
        Err(SnapshotError::Identity)
    );
    assert_eq!(input.count(), Err(SnapshotError::Identity));
    assert_eq!(input.end(), Err(SnapshotError::Identity));
    assert_eq!(reader.0.len(), 2);
}

/// Cancellation after the last table value retires the reader until a fresh restore.
#[test]
fn table_cursor_commits_with_storage() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    use jillclimb_wasm_host::{Slots, run};
    use willclimb::{Host, SnapshotReader, Storage, Value};
    use willclimb_task::Block;

    #[derive(Default)]
    struct Stop {
        local: Local,
        decoded: AtomicBool,
    }

    impl Storage for Stop {
        type Buffer<T: Send + Sync> = Slots<T>;

        fn buffer<T>(&self) -> Slots<T>
        where
            T: Send + Sync,
        {
            self.local.buffer()
        }

        fn cancelled(&self) -> bool {
            // Let the codec accept the record, then stop before committing the block.
            let stopped = self.local.cancelled();
            if self.decoded.swap(false, SeqCst) {
                self.local.cancelled.store(true, SeqCst);
            }
            stopped
        }
    }

    impl Host for Stop {}

    struct Arm<'a>(Reader<'a>, &'a Stop);

    impl SnapshotReader for Arm<'_> {
        fn read(&mut self) -> Result<Option<Record<'_>>, SnapshotError> {
            let record = self.0.read()?;
            if matches!(record, Some(Record::Value(_))) {
                self.1.decoded.store(true, SeqCst);
            }
            Ok(record)
        }
    }

    let bounds = TableBounds::new(false, 1, None).unwrap();
    let host = Stop::default();
    let mut original = Task::new(&host, Policy::default());
    run(original.charge(1)).unwrap();
    let value = Value::Ref(willclimb::Reference::Null);
    let _block = run(Block::reserve(&mut original, 1))
        .unwrap()
        .fill(value)
        .unwrap();
    let mut stream = Stream::default();
    let mut out = Output::new(&original, &mut stream).unwrap();
    out.count(1).unwrap();
    out.put(Record::Value(value)).unwrap();
    out.count(42).unwrap();
    let saved = out.finish().unwrap();
    let mut reader = Arm(Reader(&stream.0), &host);
    let (mut input, mut payer) = Input::new(&host, &mut reader, &saved, Policy::default()).unwrap();
    let table = input.table(&mut payer, bounds).unwrap();
    assert_eq!(run(table.restore()).err(), Some(Error::Cancelled.into()));
    assert_eq!(payer.live(), 0);
    assert!(host.local.cancelled.swap(false, SeqCst));
    assert_eq!(input.count(), Err(SnapshotError::Identity));
    assert_eq!(input.end(), Err(SnapshotError::Identity));
    assert_eq!(reader.0.0.len(), 1);

    let mut reader = Reader(&stream.0);
    let (mut input, mut payer) = Input::new(&host, &mut reader, &saved, Policy::default()).unwrap();
    let block = run(input.table(&mut payer, bounds).unwrap().restore()).unwrap();
    assert_eq!(block.get(&payer, 0), Ok(value));
    assert_eq!(input.count(), Ok(42));
    input.end().unwrap();
    payer.end_restore().unwrap();
    assert_eq!((payer.spent(), payer.live()), (saved.fuel, saved.memory));
}

/// Abandoning the bytes cannot allow the next record to skip unpaid memory.
#[test]
fn memory_retains_the_cursor_until_paid() {
    use jillclimb_wasm_host::run;
    use willclimb_task::Block;

    use willclimb::module::PAGE_BYTES;
    let bounds = MemoryBounds::new(false, 1, None).unwrap();
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    run(task.charge(PAGE_BYTES)).unwrap();
    let bytes = run(Block::reserve(&mut task, PAGE_BYTES))
        .unwrap()
        .fill(7u8)
        .unwrap();
    let mut stream = Stream::default();
    let mut out = Output::new(&task, &mut stream).unwrap();
    out.count(0).unwrap();
    out.count(0).unwrap();
    out.put(Record::Bytes(bytes.read(&task).unwrap())).unwrap();
    out.count(42).unwrap();
    let saved = out.finish().unwrap();
    let mut reader = Reader(&stream.0);
    let (mut input, mut owner) = Input::new(&host, &mut reader, &saved, Policy::default()).unwrap();
    drop(input.memory(&mut owner, bounds).unwrap().restore());
    assert_eq!(owner.live(), 0);
    assert_eq!(input.count(), Err(SnapshotError::Identity));

    // A cancelled copy cannot release the next count even when the signal clears.
    let mut stopped = Reader(&stream.0);
    let (mut input, mut payer) =
        Input::new(&host, &mut stopped, &saved, Policy::default()).unwrap();
    let memory = input.memory(&mut payer, bounds).unwrap();
    host.cancelled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(run(memory.restore()).err(), Some(Error::Cancelled.into()));
    host.cancelled
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(payer.live(), 0);
    assert_eq!(input.count(), Err(SnapshotError::Identity));

    // Even a twin restore has a different payer. Refusal must leave its cursor intact.
    let mut replay = Reader(&stream.0);
    let (mut input, mut twin) = Input::new(&host, &mut replay, &saved, Policy::default()).unwrap();
    assert_eq!(
        input.memory(&mut owner, bounds).err(),
        Some(Error::InvalidState.into())
    );
    let (_, bytes) = run(input.memory(&mut twin, bounds).unwrap().restore()).unwrap();
    assert_eq!(bytes.count(), PAGE_BYTES);
    assert!(bytes.read(&twin).unwrap().iter().all(|b| *b == 7));
    assert_eq!(input.count(), Ok(42));
    input.end().unwrap();
    twin.end_restore().unwrap();
    assert_eq!(twin.live(), saved.memory);
    assert_eq!(twin.spent(), saved.fuel);
}

/// Invalid tags and reversed mirror identities cannot release a partial header.
#[test]
fn malformed_memory_header_retires_the_cursor() {
    let bounds = MemoryBounds::new(false, 0, None).unwrap();
    let host = Local::default();
    let task = Task::new(&host, Policy::default());
    for prefix in [&[2, 0][..], &[1, 0, 2, 1][..]] {
        let mut stream = Stream::default();
        let mut out = Output::new(&task, &mut stream).unwrap();
        for n in prefix {
            out.count(*n).unwrap();
        }
        out.count(42).unwrap();
        let saved = out.finish().unwrap();
        let mut reader = Reader(&stream.0);
        let (mut input, mut owner) =
            Input::new(&host, &mut reader, &saved, Policy::default()).unwrap();
        assert_eq!(
            input.memory(&mut owner, bounds).err(),
            Some(SnapshotError::Identity)
        );
        assert_eq!(input.count(), Err(SnapshotError::Identity));
    }
}

/// A successful codec write that stops its task must consume the export
/// even if the host clears the stop before the next record or checkpoint.
#[test]
fn write_stop_consumes_export() {
    use core::sync::atomic::Ordering::SeqCst;

    struct Stop<'a>(&'a Local, &'a core::cell::Cell<bool>);

    impl SnapshotWriter for Stop<'_> {
        fn peer_cancelled(&mut self) -> bool {
            self.0.cancelled.store(self.1.replace(false), SeqCst);
            false
        }

        fn write(&mut self, record: Record<'_>) -> Result<(), SnapshotError> {
            assert!(!self.0.cancelled.load(SeqCst));
            if record == Record::Count(0) {
                self.0.cancelled.store(true, SeqCst);
            }
            Ok(())
        }
    }

    let host = Local::default();
    let task = Task::new(&host, Policy::default());
    let stop = core::cell::Cell::new(false);
    let mut writer = Stop(&host, &stop);

    // A peer check may stop the payer even while reporting its own success.
    let out = Output::new(&task, &mut writer).unwrap();
    stop.set(true);
    assert_eq!(out.finish(), Err(Error::Cancelled.into()));
    assert!(host.cancelled.swap(false, SeqCst));

    let mut out = Output::new(&task, &mut writer).unwrap();
    stop.set(true);
    assert_eq!(out.check_peer(), Err(Error::Cancelled));
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(out.finish(), Err(SnapshotError::Identity));

    let mut out = Output::new(&task, &mut writer).unwrap();
    stop.set(true);
    assert_eq!(out.count(1), Err(Error::Cancelled.into()));
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(out.finish(), Err(SnapshotError::Identity));

    // A later peer callback must not erase the writer's stop.
    let mut out = Output::new(&task, &mut writer).unwrap();
    let result = out.count(0);
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(out.finish(), Err(SnapshotError::Identity));
    assert_eq!(result, Err(Error::Cancelled.into()));
    let mut out = Output::new(&task, &mut writer).unwrap();
    out.count(1).unwrap();
    let checkpoint = out.finish().unwrap();
    assert_eq!(checkpoint.fuel, task.spent());
    assert_eq!(checkpoint.memory, task.live());
}

/// A header loan can stop the peer and the next payload loan can
/// resume it. Empty object and exception directories are loans too.
#[test]
fn record_loans_keep_the_peer_stop() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    };

    struct Peer<'a>(&'a AtomicBool, Stream);

    impl SnapshotWriter for Peer<'_> {
        fn peer_cancelled(&mut self) -> bool {
            self.0.load(SeqCst)
        }

        fn write(&mut self, record: Record<'_>) -> Result<(), SnapshotError> {
            assert!(!self.peer_cancelled());
            self.1.write(record)
        }
    }

    let host = Local::default();
    let bytes = jillclimb_wasm_host::wat(include_str!(
        "export_cases/record_loans_keep_the_peer_stop.wat"
    ));
    let module = willclimb::parse(&host, &bytes, willclimb::Limits::default()).unwrap();
    let mut store = willclimb::Store::new(&host, Policy::default());
    jillclimb_wasm_host::run(store.instantiate(&module, |s, _, _| s.grant_host(7))).unwrap();
    let signal = Arc::new(AtomicBool::new(false));
    host.faults().resume_read = Some(Arc::clone(&signal));
    let mut stopped = Peer(&signal, Stream::default());
    signal.store(true, SeqCst);
    assert_eq!(store.snapshot(&mut stopped), Err(Error::Cancelled.into()));
    assert!(signal.swap(false, SeqCst));
    assert!(stopped.1.0.is_empty());
    // Sweep the empty payloads, single headers and two addresses.
    for len in [0, 1, 2] {
        host.faults().cancel_read = Some((len, usize::MAX, Arc::clone(&signal)));
        let mut stream = Stream::default();
        let initial = store.snapshot(&mut stream).unwrap();
        let (_, left, _) = host.faults().cancel_read.take().unwrap();
        assert!(left < usize::MAX);
        for skip in 0..usize::MAX - left {
            host.faults().cancel_read = Some((len, skip, Arc::clone(&signal)));
            let mut writer = Peer(&signal, Stream::default());
            assert_eq!(store.snapshot(&mut writer), Err(Error::Cancelled.into()));
            assert!(signal.swap(false, SeqCst));
            let prefix = &writer.1.0;
            assert_eq!(prefix, &stream.0[..prefix.len()]);
            let mut retry = Stream::default();
            assert_eq!(store.snapshot(&mut retry).unwrap(), initial);
            assert_eq!(retry.0, stream.0);
        }
    }

    let task = Task::new(&host, Policy::default());
    let mut writer = Peer(&signal, Stream::default());
    let mut out = Output::new(&task, &mut writer).unwrap();
    signal.store(true, SeqCst);
    assert_eq!(out.check_peer(), Err(Error::Cancelled));
    signal.store(false, SeqCst);
    assert_eq!(out.finish(), Err(SnapshotError::Identity));
}

/// An incomplete page or stopped limit read cannot issue a memory record.
#[test]
fn memory_admission_requires_a_live_extent() {
    use core::sync::atomic::Ordering::SeqCst;
    use jillclimb_wasm_host::{Damage, run};

    let bounds = MemoryBounds::new(false, 0, Some(1)).unwrap();
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    run(task.charge(2)).unwrap();
    for bytes in [&[0][..], &[]] {
        let mut stream = Stream::default();
        let mut out = Output::new(&task, &mut stream).unwrap();
        out.count(0).unwrap();
        out.count(1).unwrap();
        out.put(Record::Bytes(bytes)).unwrap();
        out.count(42).unwrap();
        let saved = out.finish().unwrap();
        let mut reader = Reader(&stream.0);
        let (mut input, mut owner) =
            Input::new(&host, &mut reader, &saved, Policy::default()).unwrap();
        let expected = if bytes.is_empty() {
            host.faults().next = Some(Damage::CancelLimits);
            Error::Cancelled.into()
        } else {
            SnapshotError::Identity
        };
        assert_eq!(input.memory(&mut owner, bounds).err(), Some(expected));
        host.cancelled.store(false, SeqCst);
        assert_eq!(owner.live(), 0);
        assert_eq!(input.count(), Err(SnapshotError::Identity));
    }
}

/// Neither an oversized table nor a cancelled limit loan may lend values.
#[test]
fn table_admission_requires_a_live_extent() {
    use core::sync::atomic::Ordering::SeqCst;
    use jillclimb_wasm_host::{Damage, run};

    let bounds = TableBounds::new(false, 0, Some(0)).unwrap();
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    run(task.charge(2)).unwrap();
    for count in [1, 0] {
        let mut stream = Stream::default();
        let mut out = Output::new(&task, &mut stream).unwrap();
        out.count(count).unwrap();
        if count != 0 {
            out.put(Record::Value(willclimb::Value::Ref(
                willclimb::Reference::Null,
            )))
            .unwrap();
        }
        out.count(42).unwrap();
        let saved = out.finish().unwrap();
        let mut reader = Reader(&stream.0);
        let (mut input, mut owner) =
            Input::new(&host, &mut reader, &saved, Policy::default()).unwrap();
        let expected = if count == 0 {
            host.faults().next = Some(Damage::CancelLimits);
            Error::Cancelled.into()
        } else {
            SnapshotError::Identity
        };
        assert_eq!(input.table(&mut owner, bounds).err(), Some(expected));
        host.cancelled.store(false, SeqCst);
        assert_eq!(owner.live(), 0);
        assert_eq!(input.count(), Err(SnapshotError::Identity));
    }
}
