#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::collections::TryReserveError;
use std::future::poll_fn;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use host::{Local, run};
use jillclimb::{
    BigIntId, Capability, CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, Host,
    HostBinding, HostCall, HostResult, Limit, Policy, Realm, Resource, Value, compile,
    export_cache, import_cache,
};

const METHOD: HostBinding = HostBinding::Function {
    arity: 1,
    service: ExtensionId::new(1),
};

#[derive(Default)]
struct Services {
    offset: i32,
    receiver: Cell<Option<Value>>,
    requests: Cell<usize>,
    waiting: Cell<bool>,
    cancelled: Cell<bool>,
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

host::implement_storage!(Services);

impl ExtensionHost for Services {
    async fn extension(
        &self,
        service: ExtensionId,
        call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        self.requests.set(self.requests.get() + 1);
        self.receiver.set(Some(call.receiver()));
        poll_fn(|_| {
            if self.waiting.get() {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        let value = call
            .arguments()
            .first()
            .copied()
            .unwrap_or(Value::Undefined);
        Ok(match (service.index(), value) {
            (1, Value::Number(n)) => Some(HostResult::Return(Value::Number(
                n + f64::from(self.offset),
            ))),
            (2, _) => Some(HostResult::Throw(value)),
            (3, Value::BigInt(id)) => {
                let n = call.bigint(id).unwrap();
                match n.limbs() {
                    [] => assert!(!n.negative()),
                    [1, 0, 1] => assert!(n.negative()),
                    other => panic!("unexpected magnitude {other:?}"),
                }
                Some(HostResult::Return(value))
            }
            (4, _) => Some(HostResult::Return(Value::BigInt(BigIntId::new(u32::MAX)))),
            (5, buffer) => Some(HostResult::DetachArrayBuffer {
                buffer,
                key: call.arguments().get(1).copied(),
            }),
            (6, buffer) => Some(HostResult::DetachArrayBuffer {
                buffer,
                key: Some(Value::BigInt(BigIntId::new(u32::MAX))),
            }),
            _ => None,
        })
    }
}

#[derive(Clone, Copy)]
enum Finish {
    Resume,
    Cancel,
    Drop,
}

/// Installation grants one realm a host function on an ordinary object.
/// Revocation and rebinding never replace the original guest identity.
#[test]
fn realm_local_bindings() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let object = run(realm.install(None, "service", HostBinding::Object)).unwrap();
    let global = run(realm.install(Some(object), "global", HostBinding::Global)).unwrap();
    let binding = HostBinding::Function {
        arity: 0,
        service: ExtensionId::new(0),
    };
    let id = run(realm.install(None, "emit", binding)).unwrap();
    let options = CompileOptions::default();
    let program = run(compile(&Local, "emit;", options, &policy)).unwrap();
    for grant in [None, Some(ExtensionId::new(1))] {
        realm.bind_function(id, grant).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Object(id));
    }
    let alias = run(compile(&Local, "globalThis;", options, &policy)).unwrap();
    assert_eq!(run(realm.execute(&alias)).unwrap(), Value::Object(global));
    let other = Realm::new(&Local, &policy);
    assert!(matches!(
        other.bind_function(id, Some(ExtensionId::new(0))),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(matches!(
        run(other.execute(&program)),
        Err(ExecutionError::Exception(_))
    ));
}

/// Fresh and cached code have identical effects and throws on independent
/// hosts. Neither carries a service grant or overrides the active limit.
#[test]
fn execute_across_services() {
    let text = "sensor.read(40);";
    let opts = CompileOptions::default();
    let source = String::from(text);
    let compiled = run(compile(&Local, &source, opts, &Policy::default())).unwrap();
    drop(source);
    let cached = run(import_cache(
        &Local,
        text,
        opts,
        &Policy::permissive(),
        &mut export_cache(&compiled),
    ))
    .unwrap();
    for program in [&compiled, &cached] {
        for (offset, policy) in [(2, Policy::default()), (7, Policy::permissive())] {
            let host = Services {
                offset,
                ..Services::default()
            };
            let realm = Realm::new(&host, &policy);
            let sensor = run(realm.install(None, "sensor", HostBinding::Object)).unwrap();
            let method = run(realm.install(Some(sensor), "read", METHOD)).unwrap();
            assert_eq!(
                run(realm.execute(program)).unwrap(),
                Value::Number(f64::from(40 + offset))
            );
            assert_eq!(host.receiver.get(), Some(Value::Object(sensor)));
            realm
                .bind_function(method, Some(ExtensionId::new(2)))
                .unwrap();
            assert!(matches!(
                run(realm.execute(program)),
                Err(ExecutionError::Exception(Value::Number(40.0)))
            ));
            realm.bind_function(method, None).unwrap();
            assert!(matches!(
                run(realm.execute(program)),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::Extension
                )))
            ));
            assert_eq!(host.requests.get(), 2);
        }
        let mut policy = Policy::permissive();
        policy.set(Resource::Frames, Limit::Finite(1));
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let sensor = run(realm.install(None, "sensor", HostBinding::Object)).unwrap();
        run(realm.install(Some(sensor), "read", METHOD)).unwrap();
        assert!(matches!(
            run(realm.execute(program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
        ));
        assert_eq!(host.requests.get(), 0);
    }
}

/// Annex B changes only truthiness, loose nullish equality and typeof.
/// Calling the object still requires a grant, even through a bound function.
#[test]
fn web_callable() {
    let source = "
        let alias = legacy;
        if (alias || Boolean(alias) || typeof alias !== 'undefined') throw 1;
        if (alias != null || undefined != alias || !(alias == undefined) || !(null == alias)) throw 2;
        if (alias === undefined || alias === null || alias !== legacy || (alias ?? 5) !== alias) throw 3;
        if (alias?.(4) !== 4) throw 4;
        let derived = {__proto__: alias};
        if (!derived || derived == null || typeof derived !== 'object') throw 5;
        let bound = Function.prototype.bind.call(alias, null, 7);
        if (!bound || bound == null || typeof bound !== 'function') throw 6;
        bound();";
    let host = Services::default();
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&host, &policy);
    let binding = HostBinding::HtmlDda {
        service: ExtensionId::new(1),
    };
    let id = run(realm.install(None, "legacy", binding)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(7.0));
    realm.bind_function(id, None).unwrap();
    let call = run(compile(
        &Local,
        "bound()",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert!(matches!(
        run(realm.execute(&call)),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::Extension
        )))
    ));
    assert_eq!(host.requests.get(), 2);
}

/// During suspension no reentrant operation may access the realm. A
/// resumed call runs once. Cancelling or dropping it retires guest state.
#[test]
fn suspended_call_excludes_reentry() {
    for policy in [Policy::default(), Policy::permissive()] {
        let program = run(compile(
            &Local,
            "read(1);",
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        for finish in [Finish::Resume, Finish::Cancel, Finish::Drop] {
            let host = Services::default();
            host.waiting.set(true);
            let realm = Realm::new(&host, &policy);
            let id = run(realm.install(None, "read", METHOD)).unwrap();
            {
                let mut request = pin!(realm.execute(&program));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(request.as_mut().poll(&mut cx).is_pending());
                assert!(request.as_mut().poll(&mut cx).is_pending());
                assert!(matches!(
                    realm.bind_function(id, None),
                    Err(ExecutionError::Busy)
                ));
                assert!(matches!(
                    run(realm.run_next_job()),
                    Err(ExecutionError::Busy)
                ));
                match finish {
                    Finish::Resume => {
                        host.waiting.set(false);
                        assert!(matches!(
                            request.as_mut().poll(&mut cx),
                            Poll::Ready(Ok(Value::Number(1.0)))
                        ));
                    }
                    Finish::Cancel => {
                        host.cancelled.set(true);
                        assert!(matches!(
                            request.as_mut().poll(&mut cx),
                            Poll::Ready(Err(ExecutionError::Fault(Fault::Cancelled)))
                        ));
                    }
                    Finish::Drop => {}
                }
            }
            assert_eq!(host.requests.get(), 1);
            match finish {
                Finish::Resume => realm.bind_function(id, None).unwrap(),
                Finish::Cancel | Finish::Drop => assert!(matches!(
                    realm.bind_function(id, None),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                )),
            }
        }
    }
}

/// Callbacks borrow exact `BigInt` values and may return or throw them.
/// A missing result handle is a host fault outside guest catch blocks.
#[test]
fn integer_callbacks() {
    let code = |text| {
        run(compile(
            &Local,
            text,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap()
    };
    let echo = code("let n= -18446744073709551617n; read(0n) === 0n && read(n) === n");
    let caught = code("try { read(n) } catch (e) { e === n }");
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let method = HostBinding::Function {
            arity: 1,
            service: ExtensionId::new(3),
        };
        let id = run(realm.install(None, "read", method)).unwrap();
        assert_eq!(run(realm.execute(&echo)).unwrap(), Value::Boolean(true));
        realm.bind_function(id, Some(ExtensionId::new(2))).unwrap();
        assert_eq!(run(realm.execute(&caught)).unwrap(), Value::Boolean(true));
        realm.bind_function(id, Some(ExtensionId::new(4))).unwrap();
        assert!(matches!(
            run(realm.execute(&caught)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        assert_eq!(host.requests.get(), 4);
        assert!(matches!(
            realm.bind_function(id, None),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
}

/// Detachment preserves object identity while invalidating live views.
/// Ordinary buffers accept only an absent key. Shared buffers stay attached.
#[test]
fn detach_buffer_from_callback() {
    let source = r"
        let b = new ArrayBuffer(8);
        let view = new Uint8Array(b);
        let get = new DataView(b);
        let shared = new SharedArrayBuffer(4);
        let errors=0;
        try { detach(b, undefined) } catch(e) { if (e instanceof TypeError) errors++ }
        try { detach(b, 0) } catch(e) { if (e instanceof TypeError) errors++ }
        try { detach(shared) } catch(e) { if (e instanceof TypeError) errors++ }
        try { detach(view) } catch(e) { if (e instanceof TypeError) errors++ }
        if (b.byteLength !== 8 || shared.byteLength !== 4) throw 1;
        if (detach(b) !== undefined || detach(b) !== undefined) throw 2;
        try { get.getInt8(0) } catch(e) { if (e instanceof TypeError) errors++ }
        b.detached && b.byteLength === 0 && view.length === 0 &&
            view.buffer === b && errors === 5;
    ";
    let options = CompileOptions::default();
    let program = run(compile(&Local, source, options, &Policy::default())).unwrap();
    let invalid = run(compile(
        &Local,
        "try { detach(b) } catch(e) { 1 }",
        options,
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let binding = HostBinding::Function {
            arity: 1,
            service: ExtensionId::new(5),
        };
        let id = run(realm.install(None, "detach", binding)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        assert_eq!(host.requests.get(), 6);
        realm.bind_function(id, Some(ExtensionId::new(6))).unwrap();
        assert!(matches!(
            run(realm.execute(&invalid)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
}

/// The web slot does not propagate to bound functions or prototypes.
/// Consumers of `ToBoolean` and `IsCallable` have distinct results for it.
#[test]
fn web_consumers() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let binding = HostBinding::HtmlDda {
            service: ExtensionId::new(1),
        };
        run(realm.install(None, "legacy", binding)).unwrap();
        for source in [
            "typeof legacy === 'undefined' && (legacy && 1) === legacy && (legacy || 7) === 7",
            "let obj = {}; obj.slot = legacy; obj.slot ??= 2; obj.slot === legacy",
            "var calls = 0; legacy.valueOf = function() {calls++;return 0}; legacy == null && null == legacy && legacy == undefined && undefined == legacy && calls === 0",
            "legacy == false && 0 == legacy && calls === 2 && legacy !== false",
            "!!Object.create(legacy) && typeof Object.create(legacy) === 'object'",
            "Object.is(legacy, legacy) && !Object.is(legacy, undefined)",
            "Object.defineProperty(obj, 'hidden', {value:legacy,enumerable:legacy}); !Object.getOwnPropertyDescriptor(obj, 'hidden').enumerable",
            "Array.isArray([1]) && [1,2].filter(function(){return legacy}).length === 0",
            "[0,4].filter(legacy)[0] === 4",
            "Promise.resolve(11).then(legacy); true",
        ] {
            let program = run(compile(&Local, source, CompileOptions::default(), &policy))
                .unwrap_or_else(|err| panic!("{source}: {err:?}"));
            let result = run(realm.execute(&program));
            assert!(
                matches!(result, Ok(Value::Boolean(true))),
                "{source}: {result:?}"
            );
        }
        assert_eq!(host.requests.get(), 2);
        run(realm.run_next_job()).unwrap();
        assert_eq!(host.requests.get(), 3);
    }
}
