//! Explicit host capabilities used as Proxy traps.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb::{
    CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, Host, HostBinding,
    HostDispatch, HostResult, Policy, Realm, Value, compile,
};
use jillclimb_host::{Local, run};

const DEFER: ExtensionId = ExtensionId::new(27);

#[derive(Default)]
struct Deferred {
    cancelled: AtomicBool,
    polls: AtomicU32,
}

impl Host for Deferred {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl ExtensionHost for Deferred {
    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (host, service, call) = request.into_parts();
        assert_eq!(service, DEFER);
        poll_fn(|cx| {
            if host.polls.fetch_add(1, Relaxed) == 0 {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        let [Value::Object(target), receiver, Value::Object(array)] = call.arguments() else {
            panic!("missing original trap arguments");
        };
        assert!(matches!(call.receiver(), Value::Object(id) if id != *target && id != *array));
        assert_eq!(*receiver, Value::Number(17.0));
        Ok(call.return_argument(2))
    }
}

jillclimb_host::implement_storage!(Deferred);

/// A captured trap can suspend after revocation. Its arguments survive,
/// re-entry is denied, and cancellation bypasses catch even without quotas.
#[test]
fn suspended_trap() {
    let source = include_str!("embedding_cases/suspended_trap.js");
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        for cancel in [false, true] {
            let host = Deferred::default();
            let realm = Realm::new(&host, &policy);
            let function = HostBinding::Function {
                arity: 3,
                service: DEFER,
            };
            let id = run(realm.install(None, "defer", function)).unwrap();
            let mut evaluation = pin!(realm.execute(&program));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(evaluation.as_mut().poll(&mut cx).is_pending());
            assert_eq!(host.polls.load(Relaxed), 1);
            assert!(matches!(
                realm.bind_function(id, None),
                Err(ExecutionError::Busy)
            ));
            host.cancelled.store(cancel, Relaxed);
            let Poll::Ready(result) = evaluation.as_mut().poll(&mut cx) else {
                panic!("unexpected suspension")
            };
            if cancel {
                assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::Cancelled))
                ));
                assert_eq!(host.polls.load(Relaxed), 1);
                host.cancelled.store(false, Relaxed);
                assert!(matches!(
                    realm.bind_function(id, None),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
            } else {
                assert_eq!(result.unwrap(), Value::Boolean(true));
                assert_eq!(host.polls.load(Relaxed), 2);
                realm.bind_function(id, None).unwrap();
            }
        }
    }
}
