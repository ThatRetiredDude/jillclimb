//! Explicit host capabilities used as Proxy traps.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::collections::TryReserveError;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, Host, HostBinding, HostCall,
    HostResult, Policy, Realm, Value, compile,
};

const DEFER: ExtensionId = ExtensionId::new(27);

#[derive(Default)]
struct Deferred {
    cancelled: Cell<bool>,
    polls: Cell<u32>,
}

impl Host for Deferred {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

impl ExtensionHost for Deferred {
    async fn extension(
        &self,
        service: ExtensionId,
        call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        assert_eq!(service, DEFER);
        poll_fn(|cx| {
            self.polls.set(self.polls.get() + 1);
            if self.polls.get() == 1 {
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
        Ok(Some(HostResult::Return(Value::Object(*array))))
    }
}

host::implement_storage!(Deferred);

/// A captured trap can suspend after revocation. Its arguments survive,
/// re-entry is denied, and cancellation bypasses catch even without quotas.
#[test]
fn suspended_trap() {
    let source = r#"
        const marker = {};
        function f() { throw 1; }
        const pair = Proxy.revocable(f, {
            get apply() { pair.revoke(); return defer; }
        });
        let valid = false;
        try {
            const result = Reflect.apply(pair.proxy, 17, [marker, 9]);
            valid = result[0] === marker && result[1] === 9;
        } catch (e) { valid = false; }
        valid;
    "#;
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
            assert_eq!(host.polls.get(), 1);
            assert!(matches!(
                realm.bind_function(id, None),
                Err(ExecutionError::Busy)
            ));
            host.cancelled.set(cancel);
            let Poll::Ready(result) = evaluation.as_mut().poll(&mut cx) else {
                panic!("unexpected suspension")
            };
            if cancel {
                assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::Cancelled))
                ));
                assert_eq!(host.polls.get(), 1);
                host.cancelled.set(false);
                assert!(matches!(
                    realm.bind_function(id, None),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
            } else {
                assert_eq!(result.unwrap(), Value::Boolean(true));
                assert_eq!(host.polls.get(), 2);
                realm.bind_function(id, None).unwrap();
            }
        }
    }
}
