//! Explicit host capability rebinding at an idle checkpoint.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::Mutex;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, Host,
    HostBinding, HostCall, HostResult, Policy, Realm, Resource, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Local service and effect log. Both belong to the embedder.
struct Recorder {
    service: ExtensionId,
    digits: Mutex<f64>,
}

impl Host for Recorder {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

jillclimb_host::implement_storage!(Recorder);

impl ExtensionHost for Recorder {
    async fn extension(
        &self,
        service: ExtensionId,
        call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        if service != self.service {
            return Ok(None);
        }
        let [Value::Number(n)] = call.arguments() else {
            return Ok(Some(HostResult::Throw(Value::Null)));
        };
        let mut digits = self.digits.lock().unwrap();
        *digits = 10.0 * *digits + n;
        Ok(Some(HostResult::Return(Value::Number(n + 1.0))))
    }
}

/// A saved callback remains unbound even on the original host. A new
/// explicit grant restores its effect through aliases, a closure and two jobs.
#[test]
fn rebind_saved_callbacks() {
    check_rebinding(
        "let alias = record; Promise.resolve(3).then(alias).then(n => alias(n)); alias;",
        0,
    );
}

/// Capturing a host function before a yield never captures its grant.
/// Resumption without rebinding must fail outside the guest handler.
#[test]
fn rebind_parked_callback() {
    check_rebinding(
        "function* g(f) { try { return f(yield 0); } catch(e) { return 99; } }
         let it=g(record); it.next();
         Promise.resolve(3).then(x=>it.next(x).value).then(record); record;",
        1,
    );
}

/// Clearing the global does not clear a parked alias. The first resumed
/// job still requires a new grant, even inside a guest exception handler.
#[test]
fn rebind_awaited_callback() {
    for body in [
        "(async()=>{try{return f(await 3)}catch(e){return 99}})().then(f);",
        "async function* g(){try{const n=f(await 3); f(await n)}catch(e){return 99}}
         g().next();",
        "function C(){return {set length(n){if(n===1)f(this[0])}}}
         Array.fromAsync.call(C, {0:3,length:1}, x=>{try{return f(x)}catch(e){return 99}});",
    ] {
        let source =
            format!("(function(f){{record=null; {body} return record===null && f}})(record)");
        check_rebinding(&source, 1);
    }
}

fn check_rebinding(source: &str, parked: usize) {
    for policy in [Policy::default(), Policy::permissive()] {
        let setup = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let old = Recorder {
                service: ExtensionId::new(99),
                digits: Mutex::new(0.0),
            };
            let original = Realm::new(&old, &policy);
            let method = HostBinding::Function {
                arity: 1,
                service: old.service,
            };
            // Retain this authorized identity separately from the guest stream.
            let id = run(original.install(None, "record", method)).unwrap();
            assert_eq!(
                run(original.execute(&setup)).unwrap(),
                Value::Object(id.id())
            );
            let mut saved = Output::new(encoding);
            let checkpoint = original.snapshot(&mut saved).unwrap();
            assert_eq!(checkpoint.budget().used(Resource::Frames), parked);

            let denied = run(Realm::restore(
                &old,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            assert!(matches!(
                run(denied.run_next_job()),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::Extension
                )))
            ));
            assert_eq!(*old.digits.lock().unwrap(), 0.0);

            let new = Recorder {
                service: ExtensionId::new(7),
                digits: Mutex::new(0.0),
            };
            let resumed = run(Realm::restore(
                &new,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            let restored_id = resumed.trusted_restored_object(id.id()).unwrap();
            for (realm, service, id) in [(&original, &old, id), (&resumed, &new, restored_id)] {
                realm.bind_function(id, Some(service.service)).unwrap();
                assert!(run(realm.run_next_job()).unwrap());
                assert_eq!(*service.digits.lock().unwrap(), 3.0);
                assert!(run(realm.run_next_job()).unwrap());
                assert_eq!(*service.digits.lock().unwrap(), 34.0);
                assert!(!run(realm.run_next_job()).unwrap());
            }
            let mut expected = Output::new(encoding);
            let before = original.snapshot(&mut expected).unwrap();
            let mut actual = Output::new(encoding);
            let after = resumed.snapshot(&mut actual).unwrap();
            assert_eq!(actual.bytes(), expected.bytes());
            for &resource in Resource::ALL {
                assert_eq!(
                    after.budget().used(resource),
                    before.budget().used(resource)
                );
            }
        }
    }
}

/// Both encodings preserve the web object's internal slot and aliases,
/// while dropping the right to invoke its host service.
#[test]
fn rebind_web_callable() {
    let policy = Policy::default();
    let compile_script =
        |text: &str| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let init = compile_script("let alias = legacy;");
    let shape = compile_script(
        "!alias && alias === legacy && alias !== undefined && alias == null && typeof alias === 'undefined'",
    );
    let call = compile_script("alias(4)");
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let host = Recorder {
            service: ExtensionId::new(3),
            digits: Mutex::new(0.0),
        };
        let original = Realm::new(&host, &policy);
        let binding = HostBinding::HtmlDda {
            service: host.service,
        };
        let id = run(original.install(None, "legacy", binding)).unwrap();
        run(original.execute(&init)).unwrap();
        let mut saved = Output::new(encoding);
        let checkpoint = original.snapshot(&mut saved).unwrap();
        let restore = || {
            run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap()
        };
        let denied = restore();
        assert_eq!(run(denied.execute(&shape)).unwrap(), Value::Boolean(true));
        assert!(matches!(
            run(denied.execute(&call)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Extension
            )))
        ));
        assert_eq!(*host.digits.lock().unwrap(), 0.0);
        let resumed = restore();
        let id = resumed.trusted_restored_object(id.id()).unwrap();
        resumed.bind_function(id, Some(host.service)).unwrap();
        for realm in [&original, &resumed] {
            assert_eq!(run(realm.execute(&shape)).unwrap(), Value::Boolean(true));
            assert_eq!(run(realm.execute(&call)).unwrap(), Value::Number(5.0));
        }
        assert_eq!(*host.digits.lock().unwrap(), 44.0);
    }
}

/// Weak identities, a live iterator and registry cleanup retain the same
/// guest callable across restore. None can carry the service grant.
#[test]
fn collection_capabilities() {
    for policy in [Policy::default(), Policy::permissive()] {
        let script =
            |text: &str| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
        let setup = script(
            "
            let ref = new WeakRef(record), bucket = new WeakMap();
            let registry = new FinalizationRegistry(record), weak = new WeakSet();
            let m = new Map(), set = new Set();
            let key = Symbol('key');
            bucket.set(record, record); weak.add(key); weak.add(record);
            registry.register(key, record, key);
            registry.register(record, 5, key);
            registry.register(record, 7, key);
            m.set(record, 1); set.add(record); let it = m.keys();
            it.next(); m.clear(); m.set(record, 2);
            Promise.resolve(4).then(n=>bucket.get(ref.deref())(n));",
        );
        let check = script(
            "
            ref.deref() === record && it.next().value === record
            && typeof ref.deref() === 'undefined' && set.has(record)
            && weak.has(record) && weak.has(key) && m.get(record) === 2
            && registry.unregister(key) && !registry.unregister(key)",
        );
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let host = Recorder {
                service: ExtensionId::new(76),
                digits: Mutex::new(0.0),
            };
            let realm = Realm::new(&host, &policy);
            let id = run(realm.install(
                None,
                "record",
                HostBinding::HtmlDda {
                    service: host.service,
                },
            ))
            .unwrap();
            run(realm.execute(&setup)).unwrap();
            let mut saved = Output::new(encoding);
            let cp = realm.snapshot(&mut saved).unwrap();
            let restore = || run(Realm::restore(&host, &policy, &cp, &mut saved.input())).unwrap();
            let unbound = restore();
            assert_eq!(run(unbound.execute(&check)).unwrap(), Value::Boolean(true));
            assert!(matches!(
                run(unbound.run_next_job()),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::Extension
                )))
            ));
            assert_eq!(*host.digits.lock().unwrap(), 0.0);
            let resumed = restore();
            let id = resumed.trusted_restored_object(id.id()).unwrap();
            resumed.bind_function(id, Some(host.service)).unwrap();
            for inst in [&realm, &resumed] {
                assert_eq!(run(inst.execute(&check)).unwrap(), Value::Boolean(true));
                assert!(run(inst.run_next_job()).unwrap());
                assert!(!run(inst.run_next_job()).unwrap());
            }
            assert_eq!(*host.digits.lock().unwrap(), 44.0);
        }
    }
}

/// A captured iterator method and bound target remain aliases across restore.
/// Changing the source property never grants the lost host authority.
#[test]
fn rebind_wrapped_iterator() {
    check_rebinding(
        "const use = record.bind(null);
         const i = {next() {try {return {value:use(3)}} catch(e) {return {value:99}}}};
         const wrapped = Iterator.from(i);
         i.next = 0;
         Promise.resolve().then(()=>wrapped.next().value).then(use);
         record;",
        0,
    );
}
