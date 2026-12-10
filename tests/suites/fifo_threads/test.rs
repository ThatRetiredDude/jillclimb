//! Promise jobs can resume on another host thread while the realm stays exclusive.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::task::{Context, Poll, Waker};
use std::thread::{self, ThreadId};

use jillclimb_host::run;
use jillclimb_interpreter::{
    Checkpoint, CompileOptions, ExecutionError, Fault, Host, Policy, Program, Realm, Resource,
    SnapshotError, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    (BufferBytes, buffer_bytes, $byte:ty) => {
        type BufferBytes = Block;

        async fn buffer_bytes(&self, count: usize) -> Result<Self::BufferBytes, Self::Error> {
            self.requests.fetch_add(1, SeqCst);
            let block = Block {
                bytes: jillclimb_host::storage(count)?,
                _lease: Arc::clone(&self.blocks),
            };
            poll_fn(|cx| {
                self.polls.fetch_add(1, SeqCst);
                if self.pause.swap(false, SeqCst) {
                    cx.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
            Ok(block)
        }
    };
    ($name:ident, $method:ident, $entry:ty) => {
        jillclimb_host::implement_storage!($name, $method, $entry);
    };
}

const QUEUE: &str = "
    var trace=0;
    Promise.resolve().then(() => {
        trace=1;
        try {trace += new ArrayBuffer(8).byteLength;} catch (e) {trace=101;}
    }).then(() => {trace++;}, () => {trace=201;});
    Promise.resolve().then(() => {trace*=2;});
    trace;";

#[derive(Default)]
struct Service {
    blocks: Arc<()>,
    pause: AtomicBool,
    cancel: AtomicBool,
    requests: AtomicUsize,
    polls: AtomicUsize,
}

impl Host for Service {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancel.load(SeqCst)
    }
}

impl jillclimb_interpreter::ExtensionHost for Service {}

jillclimb_host::implement_storage!(Service => storage);

struct Block {
    bytes: Vec<u8>,
    _lease: Arc<()>,
}

impl AsRef<[u8]> for Block {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl AsMut<[u8]> for Block {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }
}

struct Saved<'a> {
    output: Output,
    checkpoint: Checkpoint,
    policy: &'a Policy,
    read: &'a Program<Vec<u8>>,
    encoding: Encoding,
}

impl Saved<'_> {
    fn open<'h>(&self, host: &'h Service) -> Realm<'h, Service> {
        run(pin!(Realm::restore(
            host,
            self.policy,
            &self.checkpoint,
            &mut self.output.input()
        )))
        .unwrap()
    }

    fn finish(&self, realm: &Realm<'_, Service>) -> (Output, Checkpoint) {
        assert!(run(pin!(realm.run_next_job())).unwrap());
        assert!(run(pin!(realm.run_next_job())).unwrap());
        assert!(!run(pin!(realm.run_next_job())).unwrap());
        assert_eq!(
            run(pin!(realm.execute(self.read))).unwrap(),
            Value::Number(19.0)
        );
        let mut data = Output::new(self.encoding);
        let checkpoint = realm.snapshot(&mut data).unwrap();
        (data, checkpoint)
    }

    fn handoff(&self, host: &Service, realm: &Realm<'_, Service>, action: Action) {
        host.pause.store(true, SeqCst);
        let mut job = pin!(realm.run_next_job());
        let (first, result) = poll_on_thread(job.as_mut());
        assert!(result.is_pending());
        assert_ne!(first, thread::current().id());
        assert_eq!(Arc::strong_count(&host.blocks), 2);
        assert_eq!(host.requests.load(SeqCst), 1);
        assert_eq!(host.polls.load(SeqCst), 1);

        let mut busy = Output::new(self.encoding);
        assert!(matches!(
            realm.snapshot(&mut busy),
            Err(SnapshotError::Busy)
        ));
        assert!(busy.bytes().is_empty());
        assert!(matches!(
            run(pin!(realm.execute(self.read))),
            Err(ExecutionError::Busy)
        ));
        assert!(matches!(
            run(pin!(realm.run_next_job())),
            Err(ExecutionError::Busy)
        ));
        let untouched = self.open(host);
        assert_eq!(
            run(pin!(untouched.execute(self.read))).unwrap(),
            Value::Number(0.0)
        );

        if matches!(action, Action::Drop) {
            return;
        }
        let cancel = matches!(action, Action::Cancel);
        host.cancel.store(cancel, SeqCst);
        let (second, ready) = poll_on_thread(job.as_mut());
        assert_ne!(first, second);
        assert_ne!(thread::current().id(), second);
        if cancel {
            assert!(matches!(
                ready,
                Poll::Ready(Err(ExecutionError::Fault(Fault::Cancelled)))
            ));
        } else {
            assert!(matches!(ready, Poll::Ready(Ok(true))));
        }
    }

    fn replay(&self, action: Action) -> (Output, Checkpoint) {
        let host = Service::default();
        let mut realm = self.open(&host);
        self.handoff(&host, &realm, action);
        assert_eq!(host.requests.load(SeqCst), 1);
        match action {
            Action::Resume => {
                assert_eq!(host.polls.load(SeqCst), 2);
            }
            Action::Cancel | Action::Drop => {
                assert_eq!(host.polls.load(SeqCst), 1);
                assert_eq!(Arc::strong_count(&host.blocks), 1);
                host.cancel.store(false, SeqCst);
                let mut closed = Output::new(self.encoding);
                assert!(matches!(
                    realm.snapshot(&mut closed),
                    Err(SnapshotError::Fault(Fault::InvalidState))
                ));
                assert!(closed.bytes().is_empty());
                assert!(matches!(
                    run(pin!(realm.execute(self.read))),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
                assert!(matches!(
                    run(pin!(realm.run_next_job())),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
                realm = self.open(&host);
                assert!(run(pin!(realm.run_next_job())).unwrap());
                assert_eq!(host.requests.load(SeqCst), 2);
            }
        }
        let result = self.finish(&realm);
        drop(realm);
        assert_eq!(Arc::strong_count(&host.blocks), 1);
        result
    }
}

#[derive(Copy, Clone)]
enum Action {
    Resume,
    Cancel,
    Drop,
}

fn poll_on_thread<F>(future: Pin<&mut F>) -> (ThreadId, Poll<F::Output>)
where
    F: Future + Send,
    F::Output: Send,
{
    thread::scope(|scope| {
        thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn_scoped(scope, move || {
                (
                    thread::current().id(),
                    future.poll(&mut Context::from_waker(Waker::noop())),
                )
            })
            .unwrap()
            .join()
            .unwrap()
    })
}

fn check_restored_queue(source: &str) {
    let original = Service::default();
    let compile_script = |source: &str| {
        run(pin!(compile(
            &original,
            source,
            CompileOptions::default(),
            &Policy::default()
        )))
        .unwrap()
    };
    let setup = compile_script(source);
    let read = compile_script("trace;");
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&original, &policy);
            assert_eq!(
                run(pin!(realm.execute(&setup))).unwrap(),
                Value::Number(0.0)
            );
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            assert_eq!(checkpoint.budget().used(Resource::Jobs), 2);
            let saved = Saved {
                output,
                checkpoint,
                policy: &policy,
                read: &read,
                encoding,
            };
            assert!(run(pin!(realm.run_next_job())).unwrap());
            let (bytes, ending) = saved.finish(&realm);
            for action in [Action::Resume, Action::Cancel, Action::Drop] {
                let (actual, resumed) = saved.replay(action);
                assert_eq!(actual.bytes(), bytes.bytes());
                for &resource in Resource::ALL {
                    assert_eq!(
                        ending.budget().used(resource),
                        resumed.budget().used(resource)
                    );
                }
            }
        }
    }
}

/// Resume preserves reaction order and charges. Cancellation and drop on a
/// distinct thread release storage and retire the partly modified realm.
#[test]
fn restored_job_handoff_keeps_exclusive_state() {
    check_restored_queue(QUEUE);
}

/// An aggregate may suspend inside its result capability after consuming the
/// final input. Recovery must restore that input and deliver exactly once.
#[test]
fn restored_aggregate_delivery_keeps_exclusive_state() {
    check_restored_queue(
        r#"
        var trace=0;
        const reason={};
        function C(exec) {
            exec(result => {
                if (result[0].status !== "rejected" || result[0].reason !== reason)
                    throw 1;
                trace++;
                try { trace += new ArrayBuffer(8).byteLength; } catch (e) { trace=101; }
                Promise.resolve().then(() => {trace++;});
            }, e => {trace=201;});
        }
        C.resolve = value => value;
        Promise.allSettled.call(C, [Promise.reject(reason)]);
        Promise.resolve().then(() => {trace*=2;});
        trace;
    "#,
    );
}
