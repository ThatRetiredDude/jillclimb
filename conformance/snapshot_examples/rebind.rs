//! Explicit host capability rebinding at an idle checkpoint.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::collections::TryReserveError;

use host::{Local, run};
use jillclimb::{
    Capability, CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, Host,
    HostBinding, HostCall, HostResult, Policy, Realm, Resource, Value, compile,
};
use snapshot_examples::{Encoding, Output};

/// Local service and effect log. Both belong to the embedder.
struct Recorder {
    service: ExtensionId,
    digits: Cell<f64>,
}

impl Host for Recorder {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

host::implement_storage!(Recorder);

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
        self.digits.set(10.0 * self.digits.get() + n);
        Ok(Some(HostResult::Return(Value::Number(n + 1.0))))
    }
}

/// A saved callback remains unbound even on the original host. A new
/// explicit grant restores its effect through aliases, a closure and two jobs.
#[test]
fn rebind_saved_callbacks() {
    for policy in [Policy::default(), Policy::permissive()] {
        let setup = run(compile(
            &Local,
            "let alias = record; Promise.resolve(3).then(alias).then(n => alias(n)); alias;",
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let old = Recorder {
                service: ExtensionId::new(99),
                digits: Cell::new(0.0),
            };
            let original = Realm::new(&old, &policy);
            let method = HostBinding::Function {
                arity: 1,
                service: old.service,
            };
            // Retain this authorized identity separately from the guest stream.
            let id = run(original.install(None, "record", method)).unwrap();
            assert_eq!(run(original.execute(&setup)).unwrap(), Value::Object(id));
            let mut saved = Output::new(encoding);
            let checkpoint = original.snapshot(&mut saved).unwrap();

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
            assert_eq!(old.digits.get(), 0.0);

            let new = Recorder {
                service: ExtensionId::new(7),
                digits: Cell::new(0.0),
            };
            let resumed = run(Realm::restore(
                &new,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            for (realm, service) in [(&original, &old), (&resumed, &new)] {
                realm.bind_function(id, Some(service.service)).unwrap();
                assert!(run(realm.run_next_job()).unwrap());
                assert_eq!(service.digits.get(), 3.0);
                assert!(run(realm.run_next_job()).unwrap());
                assert_eq!(service.digits.get(), 34.0);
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
