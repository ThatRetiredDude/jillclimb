//! Explicit shared grants from an installed host service during evaluation.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::error::Error;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Barrier, Mutex, OnceLock};
use std::task::{Context, Poll, Waker};
use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    BindingError, Capability, CompileOptions, ErrorKind, ExecutionError, ExtensionHost,
    ExtensionId, Fault, Host, HostBinding, HostCall, HostResult, Policy, Program, Realm,
    SharedArgument, SharedError, SharedId, SharedMemory, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    (BufferBytes, buffer_bytes, $element:ty) => {
        jillclimb_host::implement_storage!(BufferBytes, buffer_bytes, $element);

        fn shared_memory(&self, key: SharedId) -> Option<&SharedMemory<'_>> {
            if key != KEY || self.revoked.load(SeqCst) {
                return None;
            }
            self.shared.get()
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $element);
    };
}

const KEY: SharedId = SharedId::new(27);
const OFFER: ExtensionId = ExtensionId::new(1);
const JOIN: ExtensionId = ExtensionId::new(2);
const INSPECT: ExtensionId = ExtensionId::new(3);
const SAVE: ExtensionId = ExtensionId::new(4);
const REPLAY: ExtensionId = ExtensionId::new(5);

const LOCAL: &str =
    "var block=new SharedArrayBuffer(9,{ maxByteLength: 15 }), bytes=new Uint8Array(block);
     bytes.setFromHex('102030405060708090');";
const EXPORTED: &str = "offer(null,block)===block && inspect(null,block)";
const UNCHANGED: &str = "bytes.toHex()==='102030405060708090'";

struct Services<'a> {
    unused: Mutex<Option<&'a mut [AtomicU64]>>,
    shared: OnceLock<SharedMemory<'a>>,
    saved: Mutex<Option<HostResult>>,
    pause: AtomicBool,
    revoked: AtomicBool,
    cancelled: AtomicBool,
}

impl<'a> Services<'a> {
    fn new(words: &'a mut [AtomicU64]) -> Self {
        Self {
            unused: Mutex::new(Some(words)),
            shared: OnceLock::new(),
            saved: Mutex::new(None),
            pause: AtomicBool::new(false),
            revoked: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
        }
    }

    fn realm(&self, policy: &Policy) -> Realm<'_, Self> {
        let realm = Realm::new(self, policy);
        for (name, service) in [
            ("offer", OFFER),
            ("joinBlock", JOIN),
            ("inspect", INSPECT),
            ("save", SAVE),
            ("replay", REPLAY),
        ] {
            run(realm.install(None, name, HostBinding::Function { arity: 2, service })).unwrap();
        }
        realm
    }
}

impl Host for Services<'_> {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.load(SeqCst)
    }
}

impl ExtensionHost for Services<'_> {
    async fn extension(
        &self,
        service: ExtensionId,
        mut call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        if service == REPLAY {
            return Ok(*self.saved.lock().unwrap());
        }
        let Some(argument) = call.shared_buffer(1).unwrap() else {
            return Ok(Some(HostResult::Error(ErrorKind::Type)));
        };
        if service == INSPECT {
            let granted = matches!(argument, SharedArgument::Bound(key) if key == KEY);
            return Ok(Some(HostResult::Return(Value::Boolean(granted))));
        }
        let SharedArgument::Isolated(buffer) = argument else {
            return Ok(Some(HostResult::Error(ErrorKind::Type)));
        };
        if service == OFFER {
            let words = self.unused.lock().unwrap().take().unwrap();
            let fresh = SharedMemory::from_bytes(words, buffer.bytes(), buffer.maximum()).unwrap();
            assert!(self.shared.set(fresh).is_ok());
        }
        let result = HostResult::BindShared(buffer.bind(KEY));
        if service == SAVE {
            *self.saved.lock().unwrap() = Some(result);
            return Ok(Some(HostResult::Return(Value::Undefined)));
        }
        if self.pause.swap(false, SeqCst) {
            let mut first = true;
            poll_fn(|cx| {
                if first {
                    first = false;
                    cx.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
        }
        Ok(Some(result))
    }
}

jillclimb_host::implement_storage!(Services<'_> => storage);

#[derive(Clone, Copy, Eq, PartialEq)]
enum Resume {
    Complete,
    Cancel,
    Revoke,
    Drop,
}

fn script(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap()
}

fn check(realm: &Realm<'_, Services<'_>>, source: &str) {
    assert_eq!(
        run(realm.execute(&script(source))).unwrap(),
        Value::Boolean(true),
        "{source}"
    );
}

fn scenarios(test: impl Fn(&Services<'_>, &Policy)) {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut words = [const { AtomicU64::new(u64::MAX) }; 2];
        test(&Services::new(&mut words), &policy);
    }
}

/// An installed service copies nonzero bytes into a fresh host block.
/// Joining a live block never copies the recipient's private data over it.
#[test]
fn distribute_during_guest_execution() {
    scenarios(|host, policy| {
        let sender = host.realm(policy);
        check(&sender, &format!("{LOCAL} {EXPORTED} && {UNCHANGED}"));
        let receiver = host.realm(policy);
        check(
            &receiver,
            "var other=new SharedArrayBuffer(9,{ maxByteLength: 15 }), alias=new Uint8Array(other);
             alias.fill(255);
             joinBlock(null,other)===other && inspect(null,other)
               && alias.toHex()==='102030405060708090'",
        );
        check(&receiver, "other.grow(13); alias[8]=17; alias[12]=19; true");
        check(
            &sender,
            "block.byteLength===13 && bytes.toHex()==='10203040506070801100000013'",
        );
    });
}

/// Brands are tested directly. Missing and ordinary arguments, proxies,
/// fake prototypes and typed views cannot grant a backing or invoke accessors.
#[test]
fn argument_is_a_direct_shared_object() {
    scenarios(|host, policy| {
        let realm = host.realm(policy);
        check(&realm,
           "let block=new SharedArrayBuffer(8);
            let trapped=false, proxy=new Proxy(block,{ get(){trapped=true} });
            let reject=x=>{try{inspect(null,x);return false}catch(e){return e instanceof TypeError}};
            !inspect(null,block) && reject(null) && reject(3) && reject(proxy)
              && reject(Object.create(SharedArrayBuffer.prototype))
              && reject(new ArrayBuffer(8)) && reject(new Uint8Array(block)) && !trapped");
        check(
            &realm,
            "try{inspect(block);false}catch(e){e instanceof TypeError}",
        );
        assert!(host.shared.get().is_none());
    });
}

/// Non-current responses, pending local waits and shape mismatches
/// report precise terminal faults without altering any external bytes.
#[test]
fn rejected_grants_are_uncatchable() {
    scenarios(|host, policy| {
        let sender = host.realm(policy);
        check(&sender, &format!("{LOCAL} {EXPORTED}"));
        for (source, reason) in [
            (
                "save(null,block); replay(null,block)",
                BindingError::WrongArgument,
            ),
            (
                "joinBlock(null,new SharedArrayBuffer(9))",
                BindingError::Incompatible,
            ),
            (
                "var v=new Int32Array(block,0,1); v[0]=0;
              Atomics.waitAsync(v,0,0); joinBlock(null,block)",
                BindingError::PendingWait,
            ),
        ] {
            let realm = host.realm(policy);
            let program = script(&format!(
                "{LOCAL} try{{ {source}; bytes[0]=55; }}catch(e){{ 123; }}"
            ));
            let error = run(realm.execute(&program)).unwrap_err();
            let ExecutionError::Fault(fault) = error else {
                panic!("{error:?}")
            };
            assert_eq!(
                fault.source().unwrap().downcast_ref::<BindingError>(),
                Some(&reason)
            );
            assert_eq!(fault.to_string(), reason.to_string());
            assert!(matches!(fault, Fault::SharedBinding(value) if value==reason));
            check(&sender, UNCHANGED);
        }
    });
}

/// The proposed grant remains unpublished across suspension. Recheck
/// cancellation and authority, even when the second poll uses another thread.
#[test]
fn suspended_attachment() {
    let transfer = script(&format!(
        "{LOCAL}
         try{{ joinBlock(null,block); bytes[2]=42; bytes[1]===17; }} catch(e){{ false; }}"
    ));
    for action in [
        Resume::Complete,
        Resume::Cancel,
        Resume::Revoke,
        Resume::Drop,
    ] {
        scenarios(|host, policy| {
            let sender = host.realm(policy);
            check(&sender, &format!("{LOCAL} {EXPORTED}"));
            let receiver = host.realm(policy);
            host.pause.store(true, SeqCst);
            {
                let mut task = pin!(receiver.execute(&transfer));
                assert!(
                    task.as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                assert!(matches!(
                    run(receiver.execute(&transfer)),
                    Err(ExecutionError::Busy)
                ));
                check(&sender, "bytes[1]=17; bytes[2]===48");
                if action != Resume::Drop {
                    thread::scope(|scope| {
                        thread::Builder::new()
                            .stack_size(128 * 1024)
                            .spawn_scoped(scope, move || match action {
                                Resume::Complete => {
                                    assert_eq!(run(task).unwrap(), Value::Boolean(true))
                                }
                                Resume::Cancel => {
                                    host.cancelled.store(true, SeqCst);
                                    assert!(matches!(
                                        run(task),
                                        Err(ExecutionError::Fault(Fault::Cancelled))
                                    ));
                                }
                                Resume::Revoke => {
                                    host.revoked.store(true, SeqCst);
                                    assert!(matches!(
                                        run(task),
                                        Err(ExecutionError::Fault(Fault::MissingCapability(
                                            Capability::SharedMemory
                                        )))
                                    ));
                                }
                                Resume::Drop => unreachable!(),
                            })
                            .unwrap();
                    });
                }
            }
            host.cancelled.store(false, SeqCst);
            host.revoked.store(false, SeqCst);
            check(
                &sender,
                if action == Resume::Complete {
                    "bytes.toHex()==='10112a405060708090'"
                } else {
                    "bytes.toHex()==='101130405060708090'"
                },
            );
        });
    }
}

/// Invalid fresh data shapes fail before touching any supplied word,
/// including bytes that a later growth could reveal.
#[test]
fn reject_invalid_initial_storage() {
    let mut words = [AtomicU64::new(73)];
    let data = [0xff; 9];
    for (n, maximum, reason) in [
        (9, None, SharedError::Capacity),
        (1, Some(9), SharedError::Capacity),
        (2, Some(1), SharedError::InvalidLength),
    ] {
        assert!(
            matches!(SharedMemory::from_bytes(&mut words, &data[..n], maximum), Err(e) if e==reason)
        );
        assert_eq!(words[0].load(SeqCst), 73);
    }
}

/// A captured join callback needs a new grant after restore. Concurrent
/// grants must preserve the atomic order and the identity of each store,
/// even when independent hosts use identical registry keys.
#[test]
fn restored_join_races_the_original() {
    let setup = script(
        "var block = new SharedArrayBuffer(8), cells = new Int32Array(block);
         cells[0] = 73; var xor = false;
         var join = (f => () => f(null, block))(joinBlock);
         joinBlock",
    );
    let step = script(
        "try {
            if (join() !== block) throw 1;
            xor ? Atomics.xor(cells, 0, 3) : Atomics.add(cells, 0, 7);
         } catch (e) { -1; }",
    );
    let inspect = script("cells[0]");
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            for shared in [false, true] {
                let mut left = [AtomicU64::new(u64::MAX)];
                let mut right = [AtomicU64::new(u64::MAX)];
                let sender = Services::new(&mut left);
                let isolated = Services::new(&mut right);
                let receiver = if shared { &sender } else { &isolated };
                for service in [&sender, &isolated] {
                    check(
                        &service.realm(&policy),
                        "var fresh = new SharedArrayBuffer(8); offer(null, fresh) === fresh",
                    );
                }
                let original = sender.realm(&policy);
                let Value::Object(callback) = run(pin!(original.execute(&setup))).unwrap() else {
                    panic!("expected a callable")
                };
                let mut image = Output::new(encoding);
                let checkpoint = original.snapshot(&mut image).unwrap();
                let restore = || {
                    run(Realm::restore(
                        receiver,
                        &policy,
                        &checkpoint,
                        &mut image.input(),
                    ))
                    .unwrap()
                };
                let denied = restore();
                assert!(matches!(
                    run(pin!(denied.execute(&step))),
                    Err(ExecutionError::Fault(Fault::MissingCapability(
                        Capability::Extension
                    )))
                ));

                let restored = restore();
                restored.bind_function(callback, Some(JOIN)).unwrap();
                check(&restored, "xor = true; cells[0] === 73");
                let pair = {
                    let mut a = pin!(original.execute(&step));
                    let mut b = pin!(restored.execute(&step));
                    let mut cx = Context::from_waker(Waker::noop());
                    sender.pause.store(true, SeqCst);
                    assert!(a.as_mut().poll(&mut cx).is_pending());
                    receiver.pause.store(true, SeqCst);
                    assert!(b.as_mut().poll(&mut cx).is_pending());
                    let ready = &Barrier::new(2);
                    thread::scope(|scope| {
                        let one = scope.spawn(move || {
                            ready.wait();
                            run(a).unwrap()
                        });
                        ready.wait();
                        let two = run(b).unwrap();
                        [one.join().unwrap(), two]
                    })
                };
                let expected = if shared {
                    if pair == [Value::Number(0.0), Value::Number(7.0)] {
                        [4.0, 4.0]
                    } else {
                        assert_eq!(pair, [Value::Number(3.0), Value::Number(0.0)]);
                        [10.0, 10.0]
                    }
                } else {
                    assert_eq!(pair, [Value::Number(0.0); 2]);
                    [7.0, 3.0]
                };
                for (realm, value) in [&original, &restored].into_iter().zip(expected) {
                    assert_eq!(
                        run(pin!(realm.execute(&inspect))).unwrap(),
                        Value::Number(value)
                    );
                }
            }
        }
    }
}
