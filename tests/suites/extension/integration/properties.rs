//! Own properties of live guest objects during a host call.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::poll_fn;
use std::num::NonZeroUsize;
use std::ops::ControlFlow;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::Poll;

use jillclimb::{
    CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, FuelPump, Host, HostBinding,
    HostCall, HostDispatch, HostInput, HostResult, Immediate, Limit, ObjectHandle, OwnValue,
    Policy, PropertyKeyHandle, PumpError, Realm, Request, Resource, RootKey, Value, ValueHandle,
    compile,
};
use jillclimb_host::{Local, RealmFuel, poll, run};
use jillclimb_snapshot_examples::{Encoding, Output};

const INSPECT: ExtensionId = ExtensionId::new(0);
const REJECT: ExtensionId = ExtensionId::new(1);
const CANCEL: ExtensionId = ExtensionId::new(2);
const SAVE: ExtensionId = ExtensionId::new(3);
const RECOVER: ExtensionId = ExtensionId::new(4);

#[derive(Clone, Copy)]
enum ParkedWalk {
    Drop,
    Forget,
}

#[derive(Default)]
struct Inspector {
    pump: FuelPump<RealmFuel>,
    parked_walk: Option<ParkedWalk>,
    calls: AtomicUsize,
    visits: AtomicUsize,
    cancelled: AtomicBool,
    saved: Mutex<Option<Saved>>,
}

impl Host for Inspector {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }

    fn refill(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<NonZeroUsize, PumpError>> + Send {
        self.pump.refill(request)
    }
}

jillclimb_host::implement_storage!(Inspector);

impl ExtensionHost for Inspector {
    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (host, service, mut call) = request.into_parts();
        host.calls.fetch_add(1, Relaxed);
        if service == RECOVER {
            let saved = host.saved.lock().unwrap().take().unwrap();
            saved.recover(&mut call).await;
            return Ok(Some(HostResult::Return(Immediate::Undefined)));
        }
        let root = call.handle(HostInput::Receiver).unwrap().object().unwrap();
        if service == SAVE {
            let peer = host.saved.lock().unwrap().take();
            let saved = Saved::capture(&mut call, root, peer).await;
            *host.saved.lock().unwrap() = Some(saved);
            return Ok(Some(HostResult::Return(Immediate::Undefined)));
        }
        if service == REJECT {
            check_refusals(&mut call, root).await;
            return Ok(Some(HostResult::Return(Immediate::Boolean(true))));
        }
        if service == CANCEL {
            let result = call
                .own_keys(root, |_| {
                    host.cancelled.store(true, Relaxed);
                    ControlFlow::Break(())
                })
                .await;
            assert!(matches!(result, Err(Fault::Cancelled)));
            host.cancelled.store(false, Relaxed);
            return Ok(Some(HostResult::Return(Immediate::Null)));
        }
        assert_eq!(service, INSPECT);
        assert_eq!(call.values().next(), Some(root.value()));
        let name = b"items".map(u16::from);
        let ControlFlow::Break(key) = call.own_keys(root, ControlFlow::Break).await.unwrap() else {
            panic!("missing own name")
        };
        assert_eq!(call.string(HostInput::Handle(key.value())).unwrap(), name);
        let OwnValue::Data(ValueHandle::Object(items)) =
            call.get_own_property(root, &name).await.unwrap()
        else {
            panic!("missing nested array")
        };
        for missing in [&b"1".map(u16::from)[..], &b"missing".map(u16::from)] {
            assert_eq!(
                call.get_own_property(items, missing).await.unwrap(),
                OwnValue::Absent
            );
        }

        if let Some(action) = host.parked_walk {
            let first = call.handle(HostInput::Argument(1)).unwrap();
            let mut walk = Box::pin(call.own_keys(items, |key| {
                assert_eq!(key.value(), first);
                host.visits.fetch_add(1, Relaxed);
                ControlFlow::<()>::Continue(())
            }));
            poll_fn(|cx| {
                assert!(walk.as_mut().poll(cx).is_pending());
                if host.visits.load(Relaxed) == 0 {
                    return Poll::Pending;
                }
                let ticket = host.pump.request().unwrap();
                assert_eq!(ticket.request().resource(), Resource::Fuel);
                Poll::Ready(())
            })
            .await;
            match action {
                ParkedWalk::Drop => drop(walk),
                ParkedWalk::Forget => {
                    std::mem::forget(walk);
                    assert!(matches!(
                        call.own_keys(items, ControlFlow::Break).await,
                        Err(Fault::InvalidState)
                    ));
                    return Ok(Some(call.return_receiver()));
                }
            }
        }

        let mut keys = Vec::new();
        let end = call
            .own_keys(items, |key| {
                host.visits.fetch_add(1, Relaxed);
                keys.push(key);
                ControlFlow::<()>::Continue(())
            })
            .await
            .unwrap();
        assert!(end.is_continue());
        assert!(
            call.values()
                .skip(1)
                .map(|v| v.key().unwrap())
                .eq(keys.iter().copied())
        );
        let OwnValue::Data(big @ ValueHandle::BigInt(_)) =
            call.get_own_property(items, &[0xd800]).await.unwrap()
        else {
            panic!("missing surrogate key")
        };
        assert_eq!(call.bigint(HostInput::Handle(big)).unwrap().limbs(), &[7]);
        let expected = [
            OwnValue::Data(ValueHandle::Undefined),
            OwnValue::Data(root.value()),
            OwnValue::Data(ValueHandle::Number(f64::from(u32::MAX))),
            OwnValue::Accessor,
            OwnValue::Data(big),
            OwnValue::Data(ValueHandle::Boolean(true)),
            OwnValue::Data(root.value()),
            OwnValue::Data(ValueHandle::Null),
        ];
        assert_eq!(keys.len(), expected.len());
        for (key, value) in keys.into_iter().zip(expected) {
            assert_eq!(call.get_own_property(items, key).await.unwrap(), value);
        }
        Ok(Some(call.return_receiver()))
    }
}

struct Saved {
    child: ObjectHandle,
    keys: [PropertyKeyHandle; 2],
    roots: [RootKey; 3],
}

impl Saved {
    async fn capture(
        call: &mut HostCall<'_, Inspector>,
        root: ObjectHandle,
        peer: Option<Self>,
    ) -> Self {
        let OwnValue::Data(ValueHandle::Object(child)) = call
            .get_own_property(root, &b"child".map(u16::from))
            .await
            .unwrap()
        else {
            panic!("missing child")
        };
        let mut keys = Vec::new();
        let end = call
            .own_keys(child, |key| {
                keys.push(key);
                ControlFlow::<()>::Continue(())
            })
            .await
            .unwrap();
        assert!(end.is_continue());
        let keys: [_; 2] = keys.try_into().unwrap();
        let [name, symbol] = keys;
        assert!(matches!(name.value(), ValueHandle::String(_)));
        assert!(matches!(symbol.value(), ValueHandle::Symbol(_)));
        if let Some(peer) = peer {
            assert_eq!(peer.child.id(), child.id());
            assert_eq!(
                peer.keys.map(PropertyKeyHandle::id),
                keys.map(PropertyKeyHandle::id)
            );
            peer.check_invalid(call, child).await;
        }
        check_slots(call, child, keys).await;
        let roots = [child.value(), name.value(), symbol.value()]
            .map(|v| call.persist(HostInput::Handle(v)).unwrap());
        Self { child, keys, roots }
    }

    async fn recover(self, call: &mut HostCall<'_, Inspector>) {
        let [child, name, symbol] = self.roots.map(|r| call.resolve_handle(r).unwrap());
        let child = child.object().unwrap();
        self.check_invalid(call, child).await;
        check_slots(call, child, [name, symbol].map(|v| v.key().unwrap())).await;
        for root in self.roots {
            call.release(root).unwrap();
        }
    }

    async fn check_invalid(&self, call: &mut HostCall<'_, Inspector>, local: ObjectHandle) {
        assert!(matches!(
            call.get_own_property(self.child, &b"slot".map(u16::from))
                .await,
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            call.own_keys::<()>(self.child, |_| panic!("walked an invalid handle"))
                .await,
            Err(Fault::InvalidState)
        ));
        for key in self.keys {
            assert!(matches!(
                call.get_own_property(local, key).await,
                Err(Fault::InvalidState)
            ));
            assert!(matches!(
                call.retain(HostInput::Handle(key.value())),
                Err(Fault::InvalidState)
            ));
        }
    }
}

async fn check_slots(
    call: &mut HostCall<'_, Inspector>,
    child: ObjectHandle,
    keys: [PropertyKeyHandle; 2],
) {
    for (key, n) in keys.into_iter().zip([1.0, 2.0]) {
        assert_eq!(
            call.get_own_property(child, key).await.unwrap(),
            OwnValue::Data(ValueHandle::Number(n))
        );
    }
}

async fn check_refusals(call: &mut HostCall<'_, Inspector>, empty: ObjectHandle) {
    for i in 0..call.arguments().len() {
        let id = call
            .handle(HostInput::Argument(i))
            .unwrap()
            .object()
            .unwrap();
        assert!(matches!(
            call.get_own_property(id, &[]).await,
            Err(Fault::Unsupported)
        ));
        assert!(matches!(
            call.own_keys(id, ControlFlow::Break).await,
            Err(Fault::Unsupported)
        ));
    }
    assert!(
        call.own_keys(empty, ControlFlow::Break)
            .await
            .unwrap()
            .is_continue()
    );
}

async fn execute(
    host: &Inspector,
    policy: &Policy,
    service: ExtensionId,
    source: &str,
) -> Result<Value, ExecutionError<TryReserveError>> {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let realm = Realm::new(host, policy);
    realm
        .install(None, "inspect", HostBinding::Function { service, arity: 1 })
        .await?;
    realm.execute(&program).await
}

/// Minimum guest grants preserve aliases and visits. Cancellation stops a parked traversal.
#[test]
fn traverse_during_a_host_call() {
    for (initial, cancel) in [(usize::MAX, false), (0, false), (0, true)] {
        let host = Inspector::default();
        let mut policy = Policy::default();
        policy.set(Resource::Fuel, Limit::Finite(initial));
        policy.set(Resource::MemoryBytes, Limit::Finite(initial));
        let mut task = pin!(execute(
            &host,
            &policy,
            INSPECT,
            include_str!("properties_cases/traverse.js")
        ));
        let mut paused = false;
        let mut waited_for_keys = false;
        loop {
            match poll(task.as_mut()) {
                Poll::Ready(result) => {
                    assert_eq!(result.unwrap(), Value::Boolean(true));
                    break;
                }
                Poll::Pending => {
                    let ticket = host.pump.request().unwrap();
                    let resource = ticket.request().resource();
                    let visits = host.visits.load(Relaxed);
                    waited_for_keys |= host.calls.load(Relaxed) == 1
                        && visits == 0
                        && resource == Resource::MemoryBytes;
                    paused |= visits == 1 && resource == Resource::Fuel;
                    if paused && cancel {
                        host.cancelled.store(true, Relaxed);
                        assert!(matches!(
                            poll(task.as_mut()),
                            Poll::Ready(Err(ExecutionError::Fault(Fault::Cancelled)))
                        ));
                        assert_eq!(host.visits.load(Relaxed), 1);
                        break;
                    }
                    ticket.grant_minimum().unwrap();
                }
            }
        }
        assert_eq!(paused, initial == 0);
        assert_eq!(waited_for_keys, initial == 0);
        assert_eq!(host.calls.load(Relaxed), 1);
    }
}

/// A spread may resume after the walk drops, but must abort if cleanup never ran.
#[test]
fn abandon_parked_own_keys() {
    for action in [ParkedWalk::Drop, ParkedWalk::Forget] {
        let host = Inspector {
            parked_walk: Some(action),
            ..Inspector::default()
        };
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(0));
        let mut task = pin!(execute(
            &host,
            &policy,
            INSPECT,
            include_str!("properties_cases/traverse.js")
        ));
        let result = loop {
            match poll(task.as_mut()) {
                Poll::Ready(result) => break result,
                Poll::Pending => {
                    let ticket = host.pump.request().unwrap();
                    ticket.grant_minimum().unwrap();
                }
            }
        };
        assert_eq!(host.calls.load(Relaxed), 1);
        match action {
            ParkedWalk::Drop => {
                assert_eq!(result.unwrap(), Value::Boolean(true));
                assert_eq!(host.visits.load(Relaxed), 1 + 8);
            }
            ParkedWalk::Forget => {
                assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
                assert_eq!(host.visits.load(Relaxed), 1);
            }
        }
    }
}

/// Opaque objects fail without calling traps or poisoning later reads.
#[test]
fn rejects_exotics() {
    let result = run(execute(
        &Inspector::default(),
        &Policy::default(),
        REJECT,
        include_str!("properties_cases/reject.js"),
    ));
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// A host return cannot hide cancellation latched during the last visit.
#[test]
fn cancelled_visit() {
    let result = run(execute(
        &Inspector::default(),
        &Policy::permissive(),
        CANCEL,
        include_str!("properties_cases/cancel.js"),
    ));
    assert!(matches!(
        result,
        Err(ExecutionError::Fault(Fault::Cancelled))
    ));
}

/// Reject colliding foreign slots without a charge. After collection, only
/// the persisted roots can recover the child and its string and symbol keys.
#[test]
fn property_handles_across_realms_and_collection() {
    let policy = Policy::permissive();
    let host = Inspector::default();
    let peer = Realm::new(&host, &policy);
    let realm = Realm::new(&host, &policy);
    let binding = |service| HostBinding::Function { service, arity: 0 };
    let source = include_str!("properties_cases/handles.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for r in [&peer, &realm] {
        run(r.install(None, "inspect", binding(SAVE))).unwrap();
        run(r.execute(&program)).unwrap();
        assert!(host.saved.lock().unwrap().is_some());
    }
    for resource in [Resource::Fuel, Resource::MemoryBytes] {
        assert_eq!(peer.used(resource).unwrap(), realm.used(resource).unwrap());
    }
    realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
    let recover = run(realm.install(None, "recover", binding(RECOVER))).unwrap();
    run(realm.call(recover, ValueHandle::Undefined, &[])).unwrap();
    assert!(host.saved.lock().unwrap().is_none());
}
